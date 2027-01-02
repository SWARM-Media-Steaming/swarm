//! Persisted GUI settings: media root(s) and TMDb API key. Kept separate
//! from `ServerCore`'s own state (STUN link, library) because these are
//! needed *before* a core can even be constructed. The packaged desktop app
//! deliberately has no environment-only media-root configuration path.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// One configured AI provider (issue #235's "AI" tab) — Claude, Codex, or
/// Grok, all held to the same shape so the tab can render one row per
/// provider from a loop rather than three hand-written sections. `id` is
/// the stable key (`ai::AiProviderKind::id()`), never shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProviderSetting {
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub api_key: Option<String>,
    pub model: String,
}

/// The three supported providers, seeded disabled/keyless — a brand-new
/// install (or one upgrading from a pre-#235 settings.json) starts with
/// every advanced AI feature inert until a user opts in from the AI tab.
fn default_ai_providers() -> Vec<AiProviderSetting> {
    crate::ai::AiProviderKind::all()
        .into_iter()
        .map(|kind| AiProviderSetting {
            id: kind.id().to_string(),
            enabled: false,
            api_key: None,
            model: kind.default_model().to_string(),
        })
        .collect()
}

/// What kind of media a root is expected to hold. Declared by the user when
/// a root is added (issue #252) so the server knows what to expect in that
/// location rather than inferring purely from folder layout. `Mixed` — the
/// default and the shape every pre-#252 settings.json upgrades to — imposes
/// no expectation and behaves exactly as roots did before this field
/// existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootAssetType {
    #[default]
    Mixed,
    Movies,
    Shows,
    Music,
    PhotosVideos,
}

impl RootAssetType {
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim).unwrap_or("") {
            "" => Err("choose an asset type".to_string()),
            "mixed" => Err("choose a specific asset type".to_string()),
            "movies" => Ok(RootAssetType::Movies),
            "shows" | "tv" => Ok(RootAssetType::Shows),
            "music" => Ok(RootAssetType::Music),
            "photos_videos" | "photos-videos" => Ok(RootAssetType::PhotosVideos),
            other => Err(format!("unknown asset type \"{other}\"")),
        }
    }

    /// Human-readable label for toasts and reorganize prompts.
    pub fn label(self) -> &'static str {
        match self {
            RootAssetType::Mixed => "Mixed",
            RootAssetType::Movies => "Movies",
            RootAssetType::Shows => "TV Shows",
            RootAssetType::Music => "Music",
            RootAssetType::PhotosVideos => "Photos & videos",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRootSetting {
    pub label: String,
    pub path: String,
    /// A password-free SMB URL used to identify the share for health and
    /// reconnect. macOS also uses it to remount the share in the background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect_url: Option<String>,
    /// The kind of media this root holds — see [`RootAssetType`]. `#[serde(default)]`
    /// so every existing settings.json loads as `Mixed`.
    #[serde(default)]
    pub asset_type: RootAssetType,
}

/// A bounded accessibility check used by the desktop UI and recovery loop.
/// It performs real directory, metadata, and representative file I/O so a
/// stale SMB mount cannot pass merely because its `/Volumes` entry exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaRootHealth {
    pub label: String,
    pub path: String,
    pub available: bool,
    pub error: Option<String>,
    /// The OS denied the read. On macOS this can require a Files and Folders
    /// grant for the selected directory or network volume.
    pub permission_denied: bool,
    /// The probe did not prove the root is gone: it either ran past
    /// `PROBE_TIMEOUT` or refused to start because a previous slow read of
    /// the same path is still running. A busy SMB share trips this while
    /// remaining mounted, so callers must not treat it as an outage (#565).
    #[serde(default)]
    pub slow: bool,
    pub network_protocol: Option<String>,
}

pub fn media_root_health(roots: &[MediaRootSetting]) -> Vec<MediaRootHealth> {
    roots
        .iter()
        .map(|root| {
            let network_protocol = root.reconnect_url.as_deref().and_then(network_protocol);
            match probe_root(root) {
                Ok(_) => MediaRootHealth {
                    label: root.label.clone(),
                    path: root.path.clone(),
                    available: true,
                    error: None,
                    permission_denied: false,
                    slow: false,
                    network_protocol,
                },
                Err(error) => MediaRootHealth {
                    label: root.label.clone(),
                    path: root.path.clone(),
                    available: false,
                    permission_denied: is_permission_denied(&error),
                    slow: is_slow_probe_error(&error),
                    error: Some(error.to_string()),
                    network_protocol,
                },
            }
        })
        .collect()
}

/// A denied macOS TCC grant surfaces as EPERM ("Operation not permitted")
/// or EACCES, both of which std maps to `PermissionDenied`. Kept as a named
/// helper so the GUI's classification and its tests describe the same thing.
fn is_permission_denied(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
}

/// A probe that timed out (or refused to start because an earlier read of
/// the same path is still running, which only happens after a timeout) says
/// the share is *slow*, not gone. Both failures are built with
/// `ErrorKind::TimedOut`, so one kind check covers both (#565).
pub fn is_slow_probe_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::TimedOut
}

fn media_root_readable(root: &MediaRootSetting, progress: &Progress) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if root
        .reconnect_url
        .as_deref()
        .is_some_and(|url| url.starts_with("smb://"))
        && !smb_root_is_mounted(root)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "SMB share is not mounted",
        ));
    }
    probe_media_root(Path::new(&root.path), progress)
}

/// The UI and recovery loop give up waiting after five seconds. The worker
/// may still be inside an uncancellable filesystem call.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Eq, Hash, PartialEq)]
enum ProbeKey {
    Root(PathBuf),
    Confirmation(String),
}

static PROBES_IN_FLIGHT: LazyLock<Mutex<HashMap<ProbeKey, Progress>>> =
    LazyLock::new(Default::default);

/// The worker owns its slot until the filesystem call returns, even if the
/// caller times out, a root is removed, or a later episode starts.
struct ProbeSlot(ProbeKey);

impl Drop for ProbeSlot {
    fn drop(&mut self) {
        PROBES_IN_FLIGHT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// The waiting thread identifies the blocked operation at timeout. The worker
/// records its actual duration even if the caller has already gone away.
pub struct ReadProgress {
    path: PathBuf,
    started: Instant,
    step: &'static str,
    step_started: Instant,
    stalled: bool,
}

type Progress = Arc<Mutex<ReadProgress>>;

impl ReadProgress {
    fn new(path: PathBuf) -> Self {
        let started = Instant::now();
        Self {
            path,
            started,
            step: "mount check",
            step_started: started,
            stalled: false,
        }
    }

    fn step(progress: &Progress, step: &'static str) {
        let mut progress = progress.lock().unwrap_or_else(|e| e.into_inner());
        progress.finish_step();
        progress.step = step;
        progress.step_started = Instant::now();
    }

    fn finish_step(&mut self) {
        // A confirmation may finish between two polls.
        if self.stalled || self.step_started.elapsed() >= PROBE_TIMEOUT {
            tracing::info!(path = ?self.path, step = self.step,
                elapsed_ms = self.step_started.elapsed().as_millis() as u64,
                "stalled media storage operation finished");
            self.stalled = false;
        }
    }

    fn stalled(progress: &Progress, now: Instant) -> bool {
        let mut progress = progress.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_duration_since(progress.started) < PROBE_TIMEOUT {
            return false;
        }
        progress.mark_stalled();
        true
    }

    fn mark_stalled(&mut self) {
        if !self.stalled {
            self.stalled = true;
            tracing::info!(path = ?self.path, step = self.step,
                elapsed_ms = self.step_started.elapsed().as_millis() as u64,
                "media storage operation stalled");
        }
    }
}

pub struct Probe {
    result: mpsc::Receiver<std::io::Result<()>>,
    progress: Progress,
}

impl Probe {
    /// Confirmation reads run alongside regular health checks. Pending polls
    /// observe this same worker and never launch another read.
    pub fn poll(&self) -> Option<std::io::Result<()>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(std::io::Error::other(
                "storage read stopped unexpectedly",
            ))),
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }

    pub fn stalled(&self, now: Instant) -> bool {
        ReadProgress::stalled(&self.progress, now)
    }
}

/// A readable sibling can end an episode while its independent read is still
/// blocked. Check the live worker, even after the episode dropped its receiver.
pub fn stalled_confirmation(share: &str, now: Instant) -> bool {
    let progress = PROBES_IN_FLIGHT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ProbeKey::Confirmation(share.to_owned()))
        .cloned();
    progress.is_some_and(|progress| ReadProgress::stalled(&progress, now))
}

fn start_probe<F>(key: ProbeKey, path: PathBuf, probe: F) -> std::io::Result<Option<Probe>>
where
    F: FnOnce(&Progress) -> std::io::Result<()> + Send + 'static,
{
    let progress = {
        let mut in_flight = PROBES_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        let std::collections::hash_map::Entry::Vacant(entry) = in_flight.entry(key.clone()) else {
            return Ok(None);
        };
        let progress = Arc::new(Mutex::new(ReadProgress::new(path)));
        entry.insert(Arc::clone(&progress));
        progress
    };
    let slot = ProbeSlot(key);
    let (sender, result) = mpsc::channel();
    let worker_progress = Arc::clone(&progress);
    std::thread::Builder::new().spawn(move || {
        let result = probe(&worker_progress);
        drop(slot);
        let mut progress = worker_progress.lock().unwrap_or_else(|e| e.into_inner());
        progress.finish_step();
        let _ = sender.send(result);
    })?;
    Ok(Some(Probe { result, progress }))
}

pub fn start_share_probe(share: &str, root: &MediaRootSetting) -> std::io::Result<Option<Probe>> {
    let root = root.clone();
    start_confirmation(share, PathBuf::from(&root.path), move |progress| {
        media_root_readable(&root, progress)
    })
}

pub fn start_confirmation(
    share: &str,
    path: PathBuf,
    read: impl FnOnce(&Progress) -> std::io::Result<()> + Send + 'static,
) -> std::io::Result<Option<Probe>> {
    start_probe(ProbeKey::Confirmation(share.to_owned()), path, read)
}

fn probe_root(root: &MediaRootSetting) -> std::io::Result<()> {
    let root = root.clone();
    let key = PathBuf::from(&root.path);
    bounded_probe(key, PROBE_TIMEOUT, move |progress| {
        media_root_readable(&root, progress)
    })
}

fn bounded_probe<F>(key: PathBuf, timeout: Duration, probe: F) -> std::io::Result<()>
where
    F: FnOnce(&Progress) -> std::io::Result<()> + Send + 'static,
{
    let Some(worker) = start_probe(ProbeKey::Root(key.clone()), key.clone(), probe)? else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("an earlier read of {} is still pending", key.display()),
        ));
    };
    match worker.result.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            worker
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .mark_stalled();
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "reading {} took longer than {} seconds",
                    key.display(),
                    timeout.as_secs()
                ),
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::other(format!(
            "the read of {} stopped unexpectedly",
            key.display()
        ))),
    }
}

fn probe_media_root(path: &Path, progress: &Progress) -> std::io::Result<()> {
    const MAX_ENTRIES: usize = 32;
    const MAX_DEPTH: usize = 2;

    let mut directories = vec![(path.to_path_buf(), 0usize)];
    let mut inspected = 0usize;
    while let Some((directory, depth)) = directories.pop() {
        ReadProgress::step(progress, "listing");
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            ReadProgress::step(progress, "metadata");
            let metadata = entry.metadata()?;
            inspected += 1;
            if metadata.is_file() {
                ReadProgress::step(progress, "file read");
                let mut file = std::fs::File::open(entry.path())?;
                let mut byte = [0u8; 1];
                let _ = file.read(&mut byte)?;
                return Ok(());
            }
            if metadata.is_dir() && depth < MAX_DEPTH {
                directories.push((entry.path(), depth + 1));
            }
            ReadProgress::step(progress, "listing");
            if inspected >= MAX_ENTRIES {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn network_protocol(url: &str) -> Option<String> {
    if url.starts_with("smb://") {
        Some("SMB".to_string())
    } else {
        None
    }
}

/// Fill in missing reconnect URLs for known SMB media paths.
pub fn populate_reconnect_urls(settings: &mut Settings) -> bool {
    let mut changed = false;
    for root in &mut settings.media_roots {
        if root.reconnect_url.is_none() {
            if let Some(url) = discover_reconnect_url(&root.path) {
                root.reconnect_url = Some(url);
                changed = true;
            }
        }
    }
    changed
}

pub fn discover_reconnect_url(path: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/sbin/mount").output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        return reconnect_url_from_mount_output(path, &text);
    }
    #[cfg(windows)]
    {
        let (server, share) = windows_smb_location(Path::new(path))?;
        Some(smb_url(&server, &share, None))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

/// Serializes manual and automatic repairs. Two overlapping runs would fight
/// over the same mount points and could each leave a fresh copy behind.
static SMB_REPAIR_LOCK: Mutex<()> = Mutex::new(());

/// Make a stale SMB media root readable again. Used by the Repair SMB button
/// and by the recovery loop's automatic reconnect (see `SmbReconnectPolicy`).
/// Returns the path the root is readable at, which differs from `root.path`
/// when the share is mounted under another name (the caller re-points the
/// root there).
///
/// macOS names a second mount of a share `share-1`, `share-2`, and so on
/// whenever the original name is taken, so the share often comes back under a
/// different folder than the one configured. The steps, in order:
///
/// 1. A live, readable copy of the share anywhere is adopted as is.
/// 2. Otherwise every live copy is force-unmounted, because macOS refuses to
///    mount a share a second time while an old session is alive.
/// 3. The saved URL is reopened, and whichever copy becomes readable wins.
///
/// Only mounts on their own device count as live. After a bad unmount macOS can
/// leave a plain directory at the old mount point and a ghost entry in the
/// mount table; neither can be unmounted and neither holds a session.
pub fn repair_smb_root(root: &MediaRootSetting) -> Result<String, String> {
    let url = root
        .reconnect_url
        .as_deref()
        .filter(|url| url.starts_with("smb://"))
        .ok_or_else(|| "this media root does not have a saved SMB connection".to_string())?;
    let _repair = SMB_REPAIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    #[cfg(target_os = "macos")]
    {
        let live = live_smb_mounts(url)?;
        if let Some(path) = readable_path_on_mounts(root, &live) {
            return Ok(path);
        }

        for mount_point in &live {
            if !safe_smb_mount_point(mount_point) {
                return Err(format!(
                    "refusing to force-unmount unexpected SMB path {mount_point}"
                ));
            }
            if !run_bounded(
                "/usr/sbin/diskutil",
                &["unmount", "force", mount_point],
                SMB_UNMOUNT_TIMEOUT,
            )? {
                return Err(format!(
                    "macOS could not unmount stale SMB volume {mount_point}"
                ));
            }
        }
        if !live_smb_mounts(url)?.is_empty() {
            return Err(format!(
                "a copy of {url} is still mounted after unmounting; restart the Mac if it persists"
            ));
        }

        if !run_bounded("/usr/bin/open", &["-g", url], Duration::from_secs(15))? {
            return Err("macOS could not reopen the SMB connection".to_string());
        }

        let deadline = Instant::now() + SMB_REPAIR_WAIT;
        while Instant::now() < deadline {
            if probe_root(root).is_ok() {
                return Ok(root.path.clone());
            }
            // The configured name may be taken by a leftover directory, in
            // which case macOS mounts the share beside it instead.
            if let Some(path) =
                readable_path_on_mounts(root, &live_smb_mounts(url).unwrap_or_default())
            {
                return Ok(path);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(format!(
            "SMB reopened but {} did not become readable within {} seconds; complete any macOS credential prompt, then retry",
            root.path,
            SMB_REPAIR_WAIT.as_secs()
        ))
    }
    #[cfg(windows)]
    {
        let _ = url;
        let (server, share) = windows_smb_location(Path::new(&root.path))
            .ok_or("choose the SMB share by its network path again")?;
        if probe_root(root).is_err() {
            connect_windows_smb(&server, &share, None)?;
            probe_root(root).map_err(|error| error.to_string())?;
        }
        Ok(root.path.clone())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = url;
        Err("reconnect the SMB share in your operating system, then retry".to_string())
    }
}

#[cfg(target_os = "macos")]
const SMB_UNMOUNT_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(target_os = "macos")]
const SMB_REPAIR_WAIT: Duration = Duration::from_secs(60);

#[cfg(target_os = "macos")]
fn list_mounts() -> Result<String, String> {
    let output = Command::new("/sbin/mount")
        .output()
        .map_err(|error| format!("could not inspect mounted volumes: {error}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Mount points of the live mounts of `url`'s share, ghost entries excluded.
#[cfg(target_os = "macos")]
fn live_smb_mounts(url: &str) -> Result<Vec<String>, String> {
    Ok(smb_mount_points_for_share(url, &list_mounts()?)
        .into_iter()
        .filter(|mount_point| is_live_mount(mount_point))
        .collect())
}

/// Whether `mount_point` is a real mounted volume rather than a leftover
/// directory still named in the mount table. The check is bounded, since a
/// wedged SMB session can block even a `stat` of its mount root.
#[cfg(target_os = "macos")]
fn is_live_mount(mount_point: &str) -> bool {
    let path = PathBuf::from(mount_point);
    bounded_probe(
        PathBuf::from(format!("{mount_point}#device")),
        PROBE_TIMEOUT,
        move |progress| {
            ReadProgress::step(progress, "metadata");
            if differs_from_parent_device(&path, Path::new("/Volumes"))? {
                Ok(())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "not a mounted volume",
                ))
            }
        },
    )
    .is_ok()
}

/// A mounted volume reports a different device id than the folder it is
/// mounted in; a plain directory reports the same one.
#[cfg(all(unix, any(target_os = "macos", test)))]
fn differs_from_parent_device(path: &Path, parent: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.dev() != std::fs::metadata(parent)?.dev())
}

/// The path `root` is readable at on the first of `mounts` that serves it,
/// found by swapping the root's own `/Volumes/<name>` prefix for each mount.
#[cfg(target_os = "macos")]
fn readable_path_on_mounts(root: &MediaRootSetting, mounts: &[String]) -> Option<String> {
    let old_mount = volume_mount_point(&root.path)?;
    mounts.iter().find_map(|mount_point| {
        let candidate = rebase_path(&root.path, &old_mount, mount_point)?;
        let mut probe = root.clone();
        probe.path = candidate.clone();
        probe_root(&probe).is_ok().then_some(candidate)
    })
}

/// The `/Volumes/<name>` folder macOS mounts a share on, taken from a path
/// beneath it.
pub fn volume_mount_point(path: &str) -> Option<String> {
    let name = path
        .strip_prefix("/Volumes/")?
        .split('/')
        .next()
        .filter(|name| !name.is_empty())?;
    Some(format!("/Volumes/{name}"))
}

/// Linux users mount SMB through the OS, so there is normally no saved URL.
/// Inspect the local mount table without touching the share. A nested local
/// mount takes precedence over its enclosing network mount.
#[cfg(any(target_os = "linux", test))]
pub fn linux_smb_mount(path: &Path, mountinfo: &str) -> Option<String> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (fields, filesystem) = line.split_once(" - ")?;
            let mount = fields
                .split_whitespace()
                .nth(4)?
                .replace(r"\040", " ")
                .replace(r"\011", "\t")
                .replace(r"\012", "\n")
                .replace(r"\134", "\\");
            let smb = matches!(filesystem.split_whitespace().next(), Some("cifs" | "smb3"));
            path.starts_with(&mount).then_some((mount, smb))
        })
        .max_by_key(|(mount, _)| mount.len())
        .and_then(|(mount, smb)| smb.then_some(mount))
}

/// The group shared by every root on one Windows mapped drive. `remote_name`
/// looks a drive such as `Z:` up (see [`network_drive_remote_name`]). A known
/// share uses the same key as its saved URL, so two letters and a
/// `\\server\share` path for one share all match. Otherwise the letter itself
/// is the group.
#[cfg(any(windows, test))]
pub fn mapped_drive_group(
    path: &str,
    remote_name: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let (letter, rest) = path.split_once(':')?;
    if letter.len() != 1
        || !letter.starts_with(|c: char| c.is_ascii_alphabetic())
        || !(rest.is_empty() || rest.starts_with(['\\', '/']))
    {
        return None;
    }
    let drive = format!("{}:", letter.to_ascii_uppercase());
    let remote = remote_name(&drive)?;
    let mut parts = remote.strip_prefix(r"\\").unwrap_or_default().split('\\');
    match (parts.next(), parts.next()) {
        // `server@SSL` is a WebDAV address, not an SMB user and server.
        (Some(server), Some(share))
            if !server.is_empty() && !share.is_empty() && !server.contains('@') =>
        {
            smb_share_identity(&smb_url(server, share, None))
        }
        _ => Some(format!("mount:{drive}")),
    }
}

/// The network path behind a mapped drive such as `Z:`, or `None` for a local
/// drive. Empty when Windows cannot name the share, which can happen while the
/// network is down. Reads the local connection list, not the share.
#[cfg(windows)]
pub fn network_drive_remote_name(drive: &str) -> Option<String> {
    use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    const NO_ERROR: u32 = 0;
    const ERROR_BAD_DEVICE: u32 = 1200;
    // A remembered drive that is disconnected. Windows still names its share.
    const ERROR_CONNECTION_UNAVAIL: u32 = 1201;
    const ERROR_NOT_CONNECTED: u32 = 2250;

    let local: Vec<u16> = drive.encode_utf16().chain([0]).collect();
    let mut remote = [0u16; 1024];
    let mut length = remote.len() as u32;
    // `local` is NUL-terminated, and `length` is the size of `remote` in
    // characters. Both buffers live through the call.
    let status = unsafe { WNetGetConnectionW(local.as_ptr(), remote.as_mut_ptr(), &mut length) };
    match status {
        NO_ERROR | ERROR_CONNECTION_UNAVAIL => {
            let end = remote.iter().position(|&unit| unit == 0).unwrap_or(0);
            Some(String::from_utf16_lossy(&remote[..end]))
        }
        ERROR_BAD_DEVICE | ERROR_NOT_CONNECTED => None,
        _ => Some(String::new()),
    }
}

/// `path` with its leading `old_mount` folder replaced by `new_mount`.
fn rebase_path(path: &str, old_mount: &str, new_mount: &str) -> Option<String> {
    let rest = path.strip_prefix(old_mount)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{new_mount}{rest}"))
}

/// Move every root on the share `share_url` that lives under `old_mount` to
/// `new_mount`. Library entries are stored relative to their root, so nothing
/// in the catalog changes. Returns whether any root moved.
pub fn repoint_share_roots(
    roots: &mut [MediaRootSetting],
    share_url: &str,
    old_mount: &str,
    new_mount: &str,
) -> bool {
    let mut moved = false;
    for root in roots
        .iter_mut()
        .filter(|root| root.reconnect_url.as_deref() == Some(share_url))
    {
        if let Some(path) = rebase_path(&root.path, old_mount, new_mount) {
            root.path = path;
            moved = true;
        }
    }
    moved
}

/// Run a system command, killing it if it outlives `timeout`. A command that
/// touches a wedged SMB session can block without end, which would otherwise
/// hold the repair lock forever. Returns whether the command exited 0.
#[cfg(target_os = "macos")]
fn run_bounded(program: &str, args: &[&str], timeout: Duration) -> Result<bool, String> {
    let mut child = Command::new(program)
        .args(args)
        .spawn()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) if Instant::now() >= deadline => {
                // Deliberately not waited on: a process stuck in the kernel
                // cannot be reaped until its I/O returns.
                let _ = child.kill();
                return Err(format!(
                    "{program} did not finish within {} seconds",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(error) => return Err(format!("could not wait for {program}: {error}")),
        }
    }
}

/// Canonical `host/share` for an SMB URL (`smb://user@host/share`) or a mount
/// source (`//user:pass@host/share`). The user is dropped and the result is
/// lowercased, so both spellings of one share compare equal.
pub fn smb_share_identity(value: &str) -> Option<String> {
    let rest = value
        .strip_prefix("smb://")
        .or_else(|| value.strip_prefix("//"))?;
    let host_path = rest.rsplit_once('@').map_or(rest, |(_, host_path)| host_path);
    Some(host_path.trim_end_matches('/').to_ascii_lowercase())
}

/// Mount points of every SMB mount serving the same share as `url`, including
/// duplicates macOS created as `share-1`, `share-2`, and so on.
#[cfg(any(target_os = "macos", test))]
fn smb_mount_points_for_share(url: &str, mounts: &str) -> Vec<String> {
    let Some(wanted) = smb_share_identity(url) else {
        return Vec::new();
    };
    mounts
        .lines()
        .filter_map(|line| {
            let (source, remainder) = line.split_once(" on ")?;
            let (mount_point, _) = remainder.rsplit_once(" (")?;
            (smb_share_identity(source)? == wanted).then(|| mount_point.replace("\\040", " "))
        })
        .collect()
}

/// Decides when SWARM may remount an unreadable SMB media root without the
/// user. A dropped share usually returns within seconds, so a share must stay
/// unreadable for `SMB_RECONNECT_GRACE` before the first attempt. Failed
/// attempts back off exponentially. After `SMB_RECONNECT_MAX_FAILURES` in a
/// row the policy stops until the share reads again or the user presses Repair.
#[derive(Default)]
pub struct SmbReconnectPolicy {
    shares: HashMap<String, ShareReconnectState>,
}

#[derive(Default)]
struct ShareReconnectState {
    unreadable_since: Option<Instant>,
    failures: u32,
    next_attempt_at: Option<Instant>,
    in_progress: bool,
    gave_up: bool,
}

pub const SMB_RECONNECT_GRACE: Duration = Duration::from_secs(20);
pub const SMB_RECONNECT_MAX_FAILURES: u32 = 5;
const SMB_RECONNECT_BASE_BACKOFF: Duration = Duration::from_secs(60);

impl SmbReconnectPolicy {
    /// Record that `share` (its reconnect URL) was seen unreadable at `now`.
    pub fn observe_unreadable(&mut self, share: &str, now: Instant) {
        self.shares
            .entry(share.to_string())
            .or_default()
            .unreadable_since
            .get_or_insert(now);
    }

    /// Consecutive failed attempts for `share` since it last read.
    pub fn failure_count(&self, share: &str) -> u32 {
        self.shares.get(share).map_or(0, |state| state.failures)
    }

    /// The share reads again, so every retry and give-up state is cleared.
    pub fn observe_readable(&mut self, share: &str) {
        self.shares.remove(share);
    }

    /// Whether to remount `share` now. A `true` answer marks the attempt in
    /// progress, so a second caller cannot start an overlapping one.
    pub fn try_begin(&mut self, share: &str, now: Instant) -> bool {
        let Some(state) = self.shares.get_mut(share) else {
            return false;
        };
        let Some(since) = state.unreadable_since else {
            return false;
        };
        if state.in_progress
            || state.gave_up
            || now.duration_since(since) < SMB_RECONNECT_GRACE
            || state.next_attempt_at.is_some_and(|at| now < at)
        {
            return false;
        }
        state.in_progress = true;
        true
    }

    /// Record the outcome of an attempt. Returns `true` when this failure
    /// used up the retries, so the caller can tell the user once.
    pub fn finish(&mut self, share: &str, now: Instant, succeeded: bool) -> bool {
        let state = self.shares.entry(share.to_string()).or_default();
        state.in_progress = false;
        if succeeded {
            state.failures = 0;
            state.next_attempt_at = None;
            state.unreadable_since = None;
            return false;
        }
        state.failures += 1;
        let backoff = SMB_RECONNECT_BASE_BACKOFF * 2u32.saturating_pow(state.failures - 1);
        state.next_attempt_at = Some(now + backoff);
        if state.failures >= SMB_RECONNECT_MAX_FAILURES {
            state.gave_up = true;
            return true;
        }
        false
    }
}

fn smb_mount_point_for_path(path: &str, output: &str) -> Option<String> {
    output
        .lines()
        .filter_map(|line| {
            let (source, remainder) = line.split_once(" on ")?;
            if !source.starts_with("//") {
                return None;
            }
            let (mount_point, _) = remainder.rsplit_once(" (")?;
            let mount_point = mount_point.replace("\\040", " ");
            let matches = path == mount_point
                || path
                    .strip_prefix(&mount_point)
                    .is_some_and(|rest| rest.starts_with('/'));
            matches.then_some((mount_point.len(), mount_point))
        })
        .max_by_key(|(length, _)| *length)
        .map(|(_, mount_point)| mount_point)
}

#[cfg(target_os = "macos")]
fn smb_root_is_mounted(root: &MediaRootSetting) -> bool {
    Command::new("/sbin/mount")
        .output()
        .ok()
        .is_some_and(|output| {
            smb_mount_point_for_path(&root.path, &String::from_utf8_lossy(&output.stdout)).is_some()
        })
}

fn safe_smb_mount_point(path: &str) -> bool {
    let path = Path::new(path);
    path.parent() == Some(Path::new("/Volumes"))
        && path.file_name().is_some_and(|name| !name.is_empty())
}

fn reconnect_url_from_mount_output(path: &str, output: &str) -> Option<String> {
    output
        .lines()
        .filter_map(|line| {
            let (source, remainder) = line.split_once(" on ")?;
            let (mount_point, _) = remainder.rsplit_once(" (")?;
            let mount_point = mount_point.replace("\\040", " ");
            let root_matches = path == mount_point
                || path
                    .strip_prefix(&mount_point)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !root_matches {
                return None;
            }
            if !source.starts_with("//") {
                return None;
            }
            let authority_and_path = source.trim_start_matches('/');
            let sanitized = if let Some((userinfo, host_path)) = authority_and_path.split_once('@')
            {
                let user = userinfo.split(':').next().unwrap_or_default();
                if user.is_empty() {
                    host_path.to_string()
                } else {
                    format!("{user}@{host_path}")
                }
            } else {
                authority_and_path.to_string()
            };
            Some((mount_point.len(), format!("smb://{sanitized}")))
        })
        .max_by_key(|(mount_len, _)| *mount_len)
        .map(|(_, url)| url)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedNetworkShare {
    pub path: String,
    pub reconnect_url: String,
}

/// Mount an SMB share selected in the desktop UI. SWARM never receives or
/// stores its password because the operating system owns the prompt.
pub fn connect_smb_share(
    label: &str,
    server: &str,
    share: &str,
    username: Option<&str>,
) -> Result<MountedNetworkShare, String> {
    validate_network_share(label, server, share)?;
    if username.is_some_and(|value| {
        value.len() > 255
            || value
                .chars()
                .any(|character| matches!(character, '\0' | '\n' | '\r'))
    }) {
        return Err("enter a valid SMB username".to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let _ = label;
        mount_smb_macos(server, share, username)
    }
    #[cfg(windows)]
    {
        if server.contains([':', '[', ']', '%']) {
            return Err("use a hostname or IPv4 address for the Windows SMB connection".into());
        }
        if matches!(share, "." | "..")
            || share.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            || share.chars().any(char::is_control)
        {
            return Err("enter a Windows SMB share name without subfolders".into());
        }
        let path = format!(r"\\{server}\{share}");
        let probe_path = PathBuf::from(&path);
        if username.is_some()
            || bounded_probe(probe_path.clone(), PROBE_TIMEOUT, move |progress| {
                probe_media_root(&probe_path, progress)
            })
            .is_err()
        {
            connect_windows_smb(server, share, username)?;
        }
        Ok(MountedNetworkShare {
            path,
            reconnect_url: smb_url(server, share, None),
        })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (label, server, share, username);
        Err("mount the SMB share with your operating system, then add its local folder path".to_string())
    }
}

/// A share address without a password, as saved in `reconnect_url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareAddress {
    pub server: String,
    pub share: String,
    pub username: Option<String>,
}

/// `smb://ann@nas/Media%20Share` into its parts.
pub fn parse_share_url(url: &str) -> Option<ShareAddress> {
    let rest = url.strip_prefix("smb://")?;
    let (authority, share) = rest.split_once('/')?;
    let (user, server) = match authority.rsplit_once('@') {
        Some((user, server)) => (user.split(':').next(), server),
        None => (None, authority),
    };
    let share = percent_decode(share.trim_matches('/'));
    (!server.is_empty() && !share.is_empty()).then(|| ShareAddress {
        server: server.to_string(),
        share,
        username: user.map(percent_decode).filter(|user| !user.is_empty()),
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| value.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        out.push(hex.unwrap_or(bytes[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where a folder that was at `original` on another computer is on this one,
/// now that its share is at `mounted`: the same subfolder, if it is there.
pub fn folder_on_share(mounted: &str, original: &str) -> String {
    // `/Volumes/<share>/…` or `//server/share/…`.
    let original = original.replace('\\', "/");
    let inside = match original.strip_prefix("/Volumes/") {
        Some(rest) => rest.split_once('/').map(|(_, inside)| inside),
        None => original.strip_prefix("//").and_then(|rest| rest.splitn(3, '/').nth(2)),
    };
    let folder = inside
        .filter(|inside| !inside.is_empty())
        .map(|inside| Path::new(mounted).join(inside.replace('/', std::path::MAIN_SEPARATOR_STR)));
    match folder {
        Some(folder) => {
            let probe = folder.clone();
            match bounded_probe(folder.clone(), PROBE_TIMEOUT, move |progress| {
                probe_media_root(&probe, progress)
            }) {
                Ok(()) => folder.to_string_lossy().into_owned(),
                Err(_) => mounted.to_string(),
            }
        }
        None => mounted.to_string(),
    }
}

#[cfg(test)]
#[test]
fn share_addresses_are_read_back_as_they_were_saved() {
    let address = |server: &str, share: &str, username: Option<&str>| {
        Some(ShareAddress {
            server: server.into(),
            share: share.into(),
            username: username.map(str::to_string),
        })
    };
    assert_eq!(parse_share_url(&smb_url("nas.local", "My Media", Some("ann b"))), address("nas.local", "My Media", Some("ann b")));
    assert_eq!(parse_share_url("smb://nas/media/"), address("nas", "media", None));
    assert_eq!(parse_share_url("smb://ann:secret@nas/media"), address("nas", "media", Some("ann")));
    assert_eq!(parse_share_url("smb://nas/100%"), address("nas", "100%", None));
    for not_a_share in ["", "smb://nas", "smb:///media", "nfs://nas/media", "/Volumes/media"] {
        assert_eq!(parse_share_url(not_a_share), None, "{not_a_share}");
    }
}

#[cfg(test)]
#[test]
fn a_folder_is_found_again_on_its_share() {
    let mounted = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(mounted.path().join("TV/Shows")).unwrap();
    let mounted = mounted.path().to_str().unwrap();
    let inside = Path::new(mounted).join("TV").join("Shows").to_string_lossy().into_owned();
    assert_eq!(folder_on_share(mounted, "/Volumes/media/TV/Shows"), inside);
    assert_eq!(folder_on_share(mounted, r"\\nas\media\TV\Shows"), inside);
    for whole in ["/Volumes/media", "/Volumes/media/Missing", r"Z:\TV\Shows", r"\\nas\media", "/mnt/media/TV"] {
        assert_eq!(folder_on_share(mounted, whole), mounted, "{whole}");
    }
}

#[cfg(windows)]
fn windows_smb_location(path: &Path) -> Option<(String, String)> {
    use std::path::{Component, Prefix};
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            Some((server.to_str()?.to_owned(), share.to_str()?.to_owned()))
        }
        _ => None,
    }
}

#[cfg(all(test, windows))]
#[test]
fn windows_smb_location_recognizes_unc_roots() {
    let expected = Some(("nas.local".to_string(), "Shared Media".to_string()));
    for path in [r"\\nas.local\Shared Media\Movies", r"\\?\UNC\nas.local\Shared Media"] {
        assert_eq!(windows_smb_location(Path::new(path)), expected);
    }
    assert_eq!(windows_smb_location(Path::new(r"C:\Shared Media")), None);
    assert_eq!(network_drive_remote_name("C:"), None);
}

#[cfg(windows)]
fn connect_windows_smb(server: &str, share: &str, username: Option<&str>) -> Result<(), String> {
    use std::ptr::null;
    use windows_sys::Win32::NetworkManagement::WNet::{
        WNetAddConnection3W, CONNECT_INTERACTIVE, NETRESOURCEW, RESOURCETYPE_DISK,
    };

    let mut remote: Vec<_> = format!(r"\\{server}\{share}")
        .encode_utf16()
        .chain([0])
        .collect();
    let username: Option<Vec<_>> = username.map(|name| name.encode_utf16().chain([0]).collect());
    let resource = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        lpRemoteName: remote.as_mut_ptr(),
        ..Default::default()
    };
    // Both UTF-16 strings live through the call. A null local name requests
    // a UNC connection without assigning a drive letter. Windows owns the
    // password prompt and receives no password from SWARM.
    let status = unsafe {
        WNetAddConnection3W(
            std::ptr::null_mut(),
            &resource,
            null(),
            username.as_ref().map_or(null(), |name| name.as_ptr()),
            CONNECT_INTERACTIVE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "Windows could not connect to the SMB share: {}",
            std::io::Error::from_raw_os_error(status as i32)
        ))
    }
}

fn validate_network_share(label: &str, server: &str, share: &str) -> Result<(), String> {
    if label.is_empty()
        || label.len() > 64
        || !label
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
    {
        return Err("network-share labels may contain only letters, numbers, hyphens, underscores, and periods".to_string());
    }
    if server.is_empty()
        || server.len() > 255
        || !server
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_:[]%".contains(character))
    {
        return Err("enter a valid NAS hostname or IP address".to_string());
    }
    if share.trim_matches('/').is_empty()
        || share.len() > 1024
        || share
            .chars()
            .any(|character| character == '\0' || character == '\n' || character == '\r')
    {
        return Err("enter a valid SMB share name".to_string());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn mount_smb_macos(
    server: &str,
    share: &str,
    username: Option<&str>,
) -> Result<MountedNetworkShare, String> {
    let share = share.trim_matches('/');
    let url = smb_url(server, share, username);
    if let Some(path) = discover_smb_mount(server, share) {
        return Ok(MountedNetworkShare {
            path,
            reconnect_url: url,
        });
    }
    let status = Command::new("/usr/bin/open")
        .args(["-g", &url])
        .status()
        .map_err(|error| format!("could not open the SMB connection: {error}"))?;
    if !status.success() {
        return Err("macOS could not open the SMB connection".to_string());
    }

    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(path) = discover_smb_mount(server, share) {
            return Ok(MountedNetworkShare {
                path,
                reconnect_url: url,
            });
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("SMB did not become available within 60 seconds; finish or retry the macOS credential prompt".to_string())
}

#[cfg(target_os = "macos")]
fn discover_smb_mount(server: &str, share: &str) -> Option<String> {
    let output = Command::new("/sbin/mount").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    smb_mount_point_from_output(server, share, &text)
}

fn smb_mount_point_from_output(server: &str, share: &str, output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let (source, remainder) = line.split_once(" on ")?;
        let (mount_point, _) = remainder.rsplit_once(" (")?;
        if !source.starts_with("//") {
            return None;
        }
        let decoded_source = source.replace("\\040", " ");
        let host_path = decoded_source
            .trim_start_matches('/')
            .rsplit_once('@')
            .map_or(decoded_source.trim_start_matches('/'), |(_, value)| value);
        let (mounted_server, mounted_share) = host_path.split_once('/')?;
        (mounted_server.eq_ignore_ascii_case(server)
            && mounted_share
                .trim_matches('/')
                .eq_ignore_ascii_case(share.trim_matches('/')))
        .then(|| mount_point.replace("\\040", " "))
    })
}

fn smb_url(server: &str, share: &str, username: Option<&str>) -> String {
    let userinfo = username
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("{}@", percent_encode_url_component(value)))
        .unwrap_or_default();
    let encoded_share = share
        .split('/')
        .map(percent_encode_url_component)
        .collect::<Vec<_>>()
        .join("/");
    format!("smb://{userinfo}{server}/{encoded_share}")
}

fn percent_encode_url_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub media_roots: Vec<MediaRootSetting>,
    /// Superseded by `media_roots` — read-only now, kept only so an older
    /// settings.json (single-root, pre-this-field) still loads. Never
    /// written by this build; see `load`'s one-time upgrade below.
    #[serde(default)]
    media_root: Option<String>,
    pub tmdb_api_key: Option<String>,
    /// OpenSubtitles.com REST API key used only for user-requested subtitle
    /// search/downloads. The settings file is permission-restricted (0600).
    #[serde(default)]
    pub opensubtitles_api_key: Option<String>,
    /// Applies the measured upload budget to internet playback. LAN
    /// playback always bypasses it regardless of this setting. Missing-field
    /// (pre-toggle settings.json) default only — see the `Default` impl
    /// below for the brand-new-install default, which deliberately differs.
    #[serde(default = "default_streaming_upload_budget_enabled")]
    pub streaming_upload_budget_enabled: bool,
    /// Open the port devices away from home connect to on the home router.
    #[serde(default = "default_router_port_automatic")]
    pub router_port_automatic: bool,
    /// The port number the user forwarded on the router by hand, if any.
    #[serde(default)]
    pub router_port_manual: Option<u16>,
    /// The same for the port a Roku away from home connects to.
    #[serde(default)]
    pub roku_port_manual: Option<u16>,
    // Issue #598: the artwork disk cache is always on, so the old
    // `artwork_disk_cache_enabled` preference is gone. A settings.json that
    // still carries it (including `false`) loads fine; serde ignores the
    // unknown field and the next save drops it.
    /// Generate English subtitles locally with Whisper. The model and queue
    /// live in app data; disabling pauses work without discarding progress.
    #[serde(default)]
    pub local_transcription_enabled: bool,
    /// Disabling local end-credits analysis preserves the queue and markers.
    #[serde(default = "default_local_credits_detection_enabled")]
    pub local_credits_detection_enabled: bool,
    /// Protect playback from Whisper's sustained CPU load. Users with CPU
    /// headroom can opt out and allow both workloads to run concurrently.
    #[serde(default = "default_transcription_pause_while_streaming")]
    pub transcription_pause_while_streaming: bool,
    /// Bulk-generation preference: when true, a movie or episode that
    /// already has any subtitle track (Whisper or downloaded) is left
    /// alone rather than queued/regenerated. A user-triggered per-item
    /// generation always runs regardless of this setting.
    #[serde(default)]
    pub transcription_skip_if_subtitles_exist: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    /// Bearer token required by every MCP request. The MCP server (see
    /// `mcp.rs`) starts alongside the GUI app's core whenever this is set —
    /// there is no separate enable toggle; creating a token is the enable
    /// action. Takes effect on next launch/restart — no hot-reload, same
    /// posture as `media_root`'s pre-multi-root upgrade above having no
    /// live-apply path either.
    #[serde(default)]
    pub mcp_access_token: Option<String>,
    /// Hidden hosted-demo mode (see `demo_mode.rs`); `SWARM_DEMO_MODE=1` in
    /// the environment does the same. Never shown in the settings UI.
    #[serde(default)]
    pub demo_mode: bool,
    /// Periodically re-scan every media root for added/removed/updated
    /// files and, for anything newly found, automatically trigger metadata
    /// scraping (TMDb for movies/shows, MusicBrainz for music) — see
    /// `gui.rs`'s `start_auto_library_watch`. On by default: it reuses the
    /// same scan/scrape machinery a manual Rescan/Scrape button already
    /// runs, just on a timer, so there is no new heavy resource (unlike
    /// Whisper's model download) that would justify defaulting it off.
    #[serde(default = "default_auto_library_watch_enabled")]
    pub auto_library_watch_enabled: bool,
    /// Verify unchanged files by content after the fast path. Off by
    /// default because it intentionally performs disk reads for every file.
    #[serde(default)]
    pub comprehensive_check: bool,
    /// Index individual audio files. Off by default so music roots are
    /// handled at the artist/album level unless explicitly requested.
    #[serde(default)]
    pub scan_music_tracks: bool,
    /// Which H.264 encoder transcodes use: `"auto"` (hardware on macOS when
    /// available and healthy), `"hardware"` (pin VideoToolbox), or
    /// `"software"` (pin libx264). See `swarm_media::transcode::VideoEncoderMode`.
    #[serde(default = "default_video_encoder_mode")]
    pub video_encoder_mode: String,
    /// Server-imposed ceiling on transcode output height regardless of what a
    /// client advertises. `0` disables the cap (source/client-limited).
    #[serde(default)]
    pub max_transcode_height: u32,
    /// HLS segment length in seconds for transcoded playback. Shorter =
    /// faster start and rebuffer recovery, slightly more overhead. Clamped
    /// to >= 2 wherever it is consumed.
    #[serde(default = "default_hls_segment_seconds")]
    pub hls_segment_seconds: u32,
    /// How the app applies new releases from GitHub: `"notify"` (surface a
    /// banner; the user installs) or `"auto"` ("Automatically" in the UI —
    /// download, install and restart even during playback).
    /// A literal `"off"` — removed in issue #309 — upgrades to
    /// `"notify"` on load; see `load`. Defaults to `"notify"`.
    #[serde(default = "default_auto_update")]
    pub auto_update: String,
    /// Configured AI providers for the AI tab's advanced features (issue
    /// #235) — always exactly the three entries `default_ai_providers`
    /// seeds, present or not on disk. Adding a fourth provider later means
    /// extending that function, not this field's shape.
    #[serde(default = "default_ai_providers")]
    pub ai_providers: Vec<AiProviderSetting>,
    /// Issue #598: whether the dashboard's first-run tour has been shown
    /// (finished or skipped). Missing on every settings.json written before
    /// the tour existed, so existing installs see it once after updating,
    /// and new installs see it once after setup.
    #[serde(default)]
    pub tour_seen: bool,
}

fn default_local_credits_detection_enabled() -> bool {
    true
}

fn default_router_port_automatic() -> bool {
    true
}

fn default_streaming_upload_budget_enabled() -> bool {
    true
}

fn default_transcription_pause_while_streaming() -> bool {
    true
}

fn default_mcp_port() -> u16 {
    7890
}

fn default_auto_library_watch_enabled() -> bool {
    true
}

fn default_video_encoder_mode() -> String {
    "auto".to_string()
}

fn default_hls_segment_seconds() -> u32 {
    4
}

fn default_auto_update() -> String {
    "notify".to_string()
}

// Hand-written rather than `#[derive(Default)]` so a brand-new install (no
// settings.json at all, going through `Settings::default()` in `load` below)
// gets the exact same `mcp_port` default as an *existing* settings.json
// that simply predates this field (going through serde's per-field
// `#[serde(default = "default_mcp_port")]`) — a derived `Default` would
// silently disagree (`u16::default()` is `0`, not `default_mcp_port()`).
//
// `streaming_upload_budget_enabled` is the deliberate exception: a
// brand-new install has never run unthrottled, so it starts off (opt-in)
// rather than inheriting the `true` that only exists to keep upgrading
// installs' already-running behavior unchanged — see
// `default_streaming_upload_budget_enabled` and
// `older_settings_keep_the_upload_budget_enabled`.
impl Default for Settings {
    fn default() -> Self {
        Settings {
            media_roots: Vec::new(),
            media_root: None,
            tmdb_api_key: None,
            opensubtitles_api_key: None,
            streaming_upload_budget_enabled: false,
            router_port_automatic: default_router_port_automatic(),
            router_port_manual: None,
            roku_port_manual: None,
            local_transcription_enabled: false,
            local_credits_detection_enabled: default_local_credits_detection_enabled(),
            transcription_pause_while_streaming: true,
            // Fresh-install default: a brand-new library has never had bulk
            // Whisper scanning run over it, so start in the conservative
            // "leave anything that already has a subtitle alone" mode. An
            // existing settings.json keeps whatever it had (serde
            // missing-field default below stays `false`) — same split as
            // `streaming_upload_budget_enabled` above.
            transcription_skip_if_subtitles_exist: true,
            mcp_port: default_mcp_port(),
            mcp_access_token: None,
            demo_mode: false,
            auto_library_watch_enabled: true,
            comprehensive_check: false,
            scan_music_tracks: false,
            video_encoder_mode: default_video_encoder_mode(),
            max_transcode_height: 0,
            hls_segment_seconds: default_hls_segment_seconds(),
            auto_update: default_auto_update(),
            ai_providers: default_ai_providers(),
            tour_seen: false,
        }
    }
}

fn settings_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("settings.json")
}

/// Loads persisted settings, transparently upgrading a pre-multi-root
/// settings.json (single `media_root: Option<String>`, no `media_roots`)
/// into the new shape in memory. Not written back to disk here — the next
/// `save` call (any settings change) persists the upgraded shape naturally.
pub fn load(app_data_dir: &Path) -> Settings {
    // `text::decode`, because an edit in Notepad or PowerShell can add a byte
    // order mark, and a file that does not parse loses every setting.
    let mut settings: Settings = std::fs::read(settings_path(app_data_dir))
        .ok()
        .and_then(|contents| serde_json::from_str(&swarm_core::text::decode(&contents)).ok())
        .unwrap_or_default();
    if settings.media_roots.is_empty() {
        if let Some(path) = settings.media_root.take() {
            settings.media_roots.push(MediaRootSetting {
                label: "local".to_string(),
                path,
                reconnect_url: None,
                asset_type: RootAssetType::default(),
            });
        }
    }
    // Issue #309: "Don't check for updates" was removed from the UI — every
    // update is either applied automatically, or the
    // user is notified and installs manually. A pre-#309 settings.json still
    // holding the literal "off" upgrades to "notify" in memory, same
    // not-written-back-until-the-next-save pattern as the media_root upgrade
    // above.
    if settings.auto_update == "off" {
        settings.auto_update = default_auto_update();
    }
    settings
}

pub fn save(app_data_dir: &Path, settings: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(app_data_dir)?;
    let json = serde_json::to_string_pretty(settings).unwrap_or_default();
    let path = settings_path(app_data_dir);
    std::fs::write(&path, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Process-wide lock serializing every settings read-modify-write. A whole
/// `settings.json` is rewritten on each save, so two commands that load the
/// same snapshot concurrently and save one field each silently drop the
/// other's field (issue #562: starting subtitles restored a just-saved
/// end-credits opt-out). Hold the guard across one `load` → mutate → `save`
/// sequence so the second writer loads the first writer's save. Keep the
/// guarded section to synchronous file work only: never hold it across
/// `ServerCore` startup or any other await that could wait on a writer.
static SETTINGS_WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Acquire [`SETTINGS_WRITE_LOCK`] for one load → mutate → save sequence.
pub async fn write_lock() -> tokio::sync::MutexGuard<'static, ()> {
    SETTINGS_WRITE_LOCK.lock().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_settings_keep_the_upload_budget_enabled() {
        let dir =
            std::env::temp_dir().join(format!("swarm-settings-test-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            settings_path(&dir),
            r#"{"media_roots":[{"label":"local","path":"/media"}],"tmdb_api_key":null,"mcp_enabled":false,"mcp_port":7890}"#,
        )
        .unwrap();
        let loaded = load(&dir);
        assert!(loaded.streaming_upload_budget_enabled);
        assert!(loaded.router_port_automatic);
        assert!(!loaded.tour_seen, "an install from before the tour sees it once");
        assert!(!loaded.local_transcription_enabled);
        assert!(loaded.local_credits_detection_enabled);
        assert!(loaded.transcription_pause_while_streaming);
        assert!(!loaded.transcription_skip_if_subtitles_exist);
        assert_eq!(loaded.mcp_access_token, None);
        assert!(loaded.auto_library_watch_enabled);
        assert!(!loaded.comprehensive_check);
        assert!(!loaded.scan_music_tracks);
        // Transcoding controls default in for a config that predates them.
        assert_eq!(loaded.video_encoder_mode, "auto");
        assert_eq!(loaded.max_transcode_height, 0);
        assert_eq!(loaded.hls_segment_seconds, 4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fresh_install_defaults_the_upload_budget_off() {
        let dir =
            std::env::temp_dir().join(format!("swarm-settings-test-{}", rand::random::<u64>()));
        // No settings.json written at all — a genuinely first-ever run.
        let loaded = load(&dir);
        assert!(!loaded.streaming_upload_budget_enabled);
        // Whisper generation itself is opt-in, and a fresh library also
        // starts out skipping anything that already has subtitles.
        assert!(!loaded.local_transcription_enabled);
        assert!(loaded.local_credits_detection_enabled);
        assert!(loaded.transcription_skip_if_subtitles_exist);
        assert_eq!(loaded.video_encoder_mode, "auto");
        assert_eq!(loaded.hls_segment_seconds, 4);
        assert!(!loaded.comprehensive_check);
        assert!(!loaded.scan_music_tracks);
    }

    #[test]
    fn disabled_local_credits_detection_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            local_credits_detection_enabled: false,
            ..Settings::default()
        };
        save(dir.path(), &settings).unwrap();
        assert!(!load(dir.path()).local_credits_detection_enabled);
    }

    #[test]
    fn demo_droplet_seed_settings_load_as_intended() {
        // deploy/demo/droplet/settings.seed.json is what a new demo droplet
        // starts with. It must keep parsing into exactly these values: one
        // library folder, no TMDb key (so no copyrighted artwork or metadata
        // is fetched) and automatic updates.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            settings_path(dir.path()),
            include_str!("../../../deploy/demo/droplet/settings.seed.json"),
        )
        .unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.media_roots.len(), 1);
        assert_eq!(loaded.media_roots[0].path, "/var/lib/swarm-demo/library");
        assert_eq!(loaded.tmdb_api_key, None);
        assert_eq!(loaded.auto_update, "auto");
        assert!(!loaded.local_transcription_enabled);
        assert_eq!(loaded.opensubtitles_api_key, None);
    }

    #[test]
    fn auto_update_off_migrates_to_notify_on_load() {
        let dir = std::env::temp_dir().join(format!(
            "swarm-auto-update-settings-test-{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            settings_path(&dir),
            r#"{"media_roots":[],"tmdb_api_key":null,"auto_update":"off"}"#,
        )
        .unwrap();

        assert_eq!(load(&dir).auto_update, "notify");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retired_artwork_cache_preference_still_loads() {
        // Issue #598: an install that turned the artwork cache off keeps
        // loading its settings (the field is ignored and dropped on save).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            settings_path(dir.path()),
            r#"{"media_roots":[{"label":"local","path":"/media"}],"tmdb_api_key":"k","artwork_disk_cache_enabled":false}"#,
        )
        .unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.media_roots.len(), 1);
        assert_eq!(loaded.tmdb_api_key.as_deref(), Some("k"));
        // An edit in Notepad can add a byte order mark. That must not reset
        // everything.
        let marked = [b"\xef\xbb\xbf".as_slice(), &std::fs::read(settings_path(dir.path())).unwrap()].concat();
        std::fs::write(settings_path(dir.path()), marked).unwrap();
        assert_eq!(load(dir.path()).media_roots.len(), 1);
        save(dir.path(), &loaded).unwrap();
        let saved = std::fs::read_to_string(settings_path(dir.path())).unwrap();
        assert!(!saved.contains("artwork_disk_cache_enabled"));
    }

    #[test]
    fn tour_seen_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!load(dir.path()).tour_seen, "a new install has not seen the tour");
        let settings = Settings {
            tour_seen: true,
            ..Settings::default()
        };
        save(dir.path(), &settings).unwrap();
        assert!(load(dir.path()).tour_seen);
    }

    #[test]
    fn root_asset_type_requires_and_parses_specific_ui_values() {
        assert!(RootAssetType::parse(None).is_err());
        assert!(RootAssetType::parse(Some("")).is_err());
        assert!(RootAssetType::parse(Some("mixed")).is_err());
        assert_eq!(RootAssetType::parse(Some("movies")).unwrap(), RootAssetType::Movies);
        assert_eq!(RootAssetType::parse(Some("shows")).unwrap(), RootAssetType::Shows);
        assert_eq!(RootAssetType::parse(Some("tv")).unwrap(), RootAssetType::Shows);
        assert_eq!(RootAssetType::parse(Some("music")).unwrap(), RootAssetType::Music);
        assert_eq!(
            RootAssetType::parse(Some("photos_videos")).unwrap(),
            RootAssetType::PhotosVideos
        );
        assert!(RootAssetType::parse(Some("games")).is_err());
    }

    #[test]
    fn media_root_setting_without_asset_type_loads_as_mixed() {
        let json = r#"{"label":"local","path":"/media"}"#;
        let parsed: MediaRootSetting = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.asset_type, RootAssetType::Mixed);
    }

    #[test]
    fn media_root_health_reports_readable_and_missing_roots() {
        let dir =
            std::env::temp_dir().join(format!("swarm-root-health-test-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("disconnected-share");
        let roots = vec![
            MediaRootSetting {
                label: "local".into(),
                path: dir.to_string_lossy().into_owned(),
                reconnect_url: None,
                asset_type: RootAssetType::default(),
            },
            MediaRootSetting {
                label: "nas".into(),
                path: missing.to_string_lossy().into_owned(),
                reconnect_url: Some("smb://nas/share".into()),
                asset_type: RootAssetType::default(),
            },
        ];

        let health = media_root_health(&roots);
        assert!(health[0].available);
        assert_eq!(health[0].error, None);
        assert!(!health[0].permission_denied);
        assert!(!health[0].slow);
        assert!(!health[1].available);
        assert!(health[1].error.is_some());
        // A missing path is "not connected", never a permission problem.
        assert!(!health[1].permission_denied);
        // A really unmounted/missing root is a hard error, never slow: it
        // notifies immediately and rescans on recovery without debouncing
        // (#565, follow-up #567).
        assert!(!health[1].slow);
        assert_eq!(health[1].network_protocol.as_deref(), Some("SMB"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn media_root_health_flags_a_permission_denied_root() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir()
            .join(format!("swarm-root-denied-test-{}", rand::random::<u64>()));
        let locked = dir.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("movie.mkv"), b"media").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        let roots = vec![MediaRootSetting {
            label: "locked".into(),
            path: locked.to_string_lossy().into_owned(),
            reconnect_url: None,
            asset_type: RootAssetType::default(),
        }];
        let health = media_root_health(&roots);

        // Running as root ignores the mode bits; only assert when the read
        // actually got refused, which is the case this test exists for.
        if !health[0].available {
            assert!(
                health[0].permission_denied,
                "a refused read should classify as permission_denied, got {:?}",
                health[0].error
            );
        }

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn media_root_probe_reads_a_nested_representative_file() {
        let dir =
            std::env::temp_dir().join(format!("swarm-root-probe-test-{}", rand::random::<u64>()));
        let nested = dir.join("movies").join("Example Movie");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("movie.mkv"), b"media").unwrap();

        let path = dir.clone();
        assert!(bounded_probe(dir.clone(), PROBE_TIMEOUT, move |progress| {
            probe_media_root(&path, progress)
        }).is_ok());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn slow_probe_errors_classify_as_slow_not_gone() {
        // Both slow failure shapes from `bounded_probe` — a read that ran
        // past the timeout, and the "still pending" refusal on the next
        // poll — use `ErrorKind::TimedOut` (#565).
        let timed_out = std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "reading /Volumes/share/shows took longer than 5 seconds",
        );
        assert!(is_slow_probe_error(&timed_out));
        let pending = std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "an earlier read of /Volumes/share/music is still pending",
        );
        assert!(is_slow_probe_error(&pending));
        // Real outages are never slow: unmounted, missing, or denied.
        for kind in [
            std::io::ErrorKind::NotConnected,
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::Other,
        ] {
            assert!(!is_slow_probe_error(&std::io::Error::new(kind, "gone")));
        }
    }

    #[test]
    fn macos_mount_output_selects_longest_share_and_strips_password() {
        let mounts = "//guest:secret@nas.local/share on /Volumes/share (smbfs, nodev)\n//other@nas.local/archive on /Volumes/archive (smbfs)";
        assert_eq!(
            reconnect_url_from_mount_output("/Volumes/share/movies", mounts).as_deref(),
            Some("smb://guest@nas.local/share")
        );
    }

    #[test]
    fn smb_mount_matching_ignores_username_and_decodes_mount_point_spaces() {
        let mounts = "//jerrod@NAS.local/Media on /Volumes/NAS\\040Media (smbfs, nodev)";
        assert_eq!(
            smb_mount_point_from_output("nas.local", "media", mounts).as_deref(),
            Some("/Volumes/NAS Media")
        );
    }

    #[test]
    fn smb_repair_resolves_only_the_containing_mounted_volume() {
        let mounts = "//user@nas.local/media on /Volumes/media (smbfs, nodev)\n//user@nas.local/media2 on /Volumes/media2 (smbfs, nodev)\n/dev/disk3s1 on /Volumes/local (apfs)";
        assert_eq!(
            smb_mount_point_for_path("/Volumes/media/movies", mounts).as_deref(),
            Some("/Volumes/media")
        );
        assert!(safe_smb_mount_point("/Volumes/media"));
        assert!(!safe_smb_mount_point("/"));
        assert!(!safe_smb_mount_point("/Volumes"));
        assert!(!safe_smb_mount_point("/Users/example/media"));
    }

    #[test]
    fn smb_url_encodes_user_and_share_without_accepting_a_password() {
        assert_eq!(
            smb_url("nas.local", "Family Media/Movies", Some("media user")),
            "smb://media%20user@nas.local/Family%20Media/Movies"
        );
    }

    #[test]
    fn network_share_validation_rejects_shell_metacharacters_in_server() {
        assert!(validate_network_share("movies", "nas.local;touch bad", "/media").is_err());
        assert!(validate_network_share("movies", "nas.local", "/media").is_ok());
    }

    #[test]
    fn smb_share_identity_matches_the_url_and_the_mount_source() {
        assert_eq!(
            smb_share_identity("smb://GUEST@batocera.local/share").as_deref(),
            Some("batocera.local/share")
        );
        assert_eq!(
            smb_share_identity("//GUEST:@Batocera.local/share").as_deref(),
            Some("batocera.local/share")
        );
        assert_eq!(smb_share_identity("/dev/disk3s5"), None);
    }

    #[test]
    fn smb_mount_points_for_share_includes_duplicate_copies_only() {
        let mounts = "\
//GUEST:@batocera.local/share on /Volumes/share (smbfs, nodev, nosuid, noowners, mounted by Jerrod)
//GUEST:@batocera.local/share on /Volumes/share-1 (smbfs, nodev, nosuid, noowners, quarantine, mounted by Jerrod)
//GUEST:@batocera.local/other on /Volumes/other (smbfs, nodev, mounted by Jerrod)
/dev/disk3s5 on /System/Volumes/Data (apfs, local, journaled)
";
        assert_eq!(
            smb_mount_points_for_share("smb://GUEST@batocera.local/share", mounts),
            vec!["/Volumes/share".to_string(), "/Volumes/share-1".to_string()]
        );
    }

    #[test]
    fn volume_mount_point_is_the_first_folder_under_volumes() {
        assert_eq!(
            volume_mount_point("/Volumes/share/movies").as_deref(),
            Some("/Volumes/share")
        );
        assert_eq!(
            volume_mount_point("/Volumes/share-1").as_deref(),
            Some("/Volumes/share-1")
        );
        assert_eq!(volume_mount_point("/Users/me/movies"), None);
        assert_eq!(volume_mount_point("/Volumes/"), None);
    }

    #[test]
    fn rebase_path_swaps_only_a_whole_leading_folder() {
        assert_eq!(
            rebase_path("/Volumes/share/movies", "/Volumes/share", "/Volumes/share-1").as_deref(),
            Some("/Volumes/share-1/movies")
        );
        assert_eq!(
            rebase_path("/Volumes/share", "/Volumes/share", "/Volumes/share-1").as_deref(),
            Some("/Volumes/share-1")
        );
        // "/Volumes/share-1" must not be treated as being under "/Volumes/share".
        assert_eq!(
            rebase_path("/Volumes/share-1/movies", "/Volumes/share", "/Volumes/x"),
            None
        );
    }

    #[test]
    fn repoint_share_roots_moves_only_roots_on_that_share_and_mount() {
        let root = |label: &str, path: &str, url: Option<&str>| MediaRootSetting {
            label: label.into(),
            path: path.into(),
            reconnect_url: url.map(str::to_string),
            asset_type: RootAssetType::default(),
        };
        let share = "smb://GUEST@batocera.local/share";
        let mut roots = vec![
            root("movies", "/Volumes/share/movies", Some(share)),
            root("music", "/Volumes/share/music", Some(share)),
            root("other", "/Volumes/share/other", Some("smb://nas/elsewhere")),
            root("local", "/Users/me/media", None),
        ];

        assert!(repoint_share_roots(&mut roots, share, "/Volumes/share", "/Volumes/share-1"));
        assert_eq!(roots[0].path, "/Volumes/share-1/movies");
        assert_eq!(roots[1].path, "/Volumes/share-1/music");
        assert_eq!(roots[2].path, "/Volumes/share/other");
        assert_eq!(roots[3].path, "/Users/me/media");
        assert!(!repoint_share_roots(&mut roots, share, "/Volumes/share", "/Volumes/share-2"));
    }

    #[test]
    #[cfg(unix)]
    fn a_plain_directory_is_not_a_separate_device_from_its_parent() {
        let parent =
            std::env::temp_dir().join(format!("swarm-device-test-{}", rand::random::<u64>()));
        let child = parent.join("leftover");
        std::fs::create_dir_all(&child).unwrap();

        assert!(!differs_from_parent_device(&child, &parent).unwrap());
        assert!(differs_from_parent_device(&parent.join("missing"), &parent).is_err());

        std::fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn smb_failure_count_resets_when_the_share_reads_again() {
        let share = "smb://GUEST@batocera.local/share";
        let start = Instant::now();
        let mut policy = SmbReconnectPolicy::default();
        policy.observe_unreadable(share, start);
        assert!(policy.try_begin(share, start + SMB_RECONNECT_GRACE));
        policy.finish(share, start + SMB_RECONNECT_GRACE, false);
        assert_eq!(policy.failure_count(share), 1);
        policy.observe_readable(share);
        assert_eq!(policy.failure_count(share), 0);
    }

    #[test]
    fn smb_reconnect_waits_out_the_grace_period_then_backs_off() {
        let share = "smb://GUEST@batocera.local/share";
        let start = Instant::now();
        let mut policy = SmbReconnectPolicy::default();
        policy.observe_unreadable(share, start);

        assert!(!policy.try_begin(share, start + SMB_RECONNECT_GRACE - Duration::from_secs(1)));
        let first = start + SMB_RECONNECT_GRACE;
        assert!(policy.try_begin(share, first));
        assert!(
            !policy.try_begin(share, first),
            "an attempt in progress must block an overlapping one"
        );
        assert!(!policy.finish(share, first, false));
        assert!(!policy.try_begin(share, first + Duration::from_secs(59)));
        assert!(policy.try_begin(share, first + Duration::from_secs(60)));
    }

    #[test]
    fn smb_reconnect_gives_up_after_consecutive_failures_until_readable_again() {
        let share = "smb://GUEST@batocera.local/share";
        let start = Instant::now();
        let mut policy = SmbReconnectPolicy::default();
        policy.observe_unreadable(share, start);

        let mut now = start + SMB_RECONNECT_GRACE;
        for attempt in 1..=SMB_RECONNECT_MAX_FAILURES {
            assert!(policy.try_begin(share, now), "attempt {attempt} should start");
            let gave_up = policy.finish(share, now, false);
            assert_eq!(gave_up, attempt == SMB_RECONNECT_MAX_FAILURES);
            now += Duration::from_secs(3600);
        }
        assert!(
            !policy.try_begin(share, now),
            "automatic retries must stop after giving up"
        );

        policy.observe_readable(share);
        policy.observe_unreadable(share, now);
        assert!(policy.try_begin(share, now + SMB_RECONNECT_GRACE));
    }

    #[test]
    fn smb_reconnect_success_restarts_the_grace_period_for_the_next_outage() {
        let share = "smb://GUEST@batocera.local/share";
        let start = Instant::now();
        let mut policy = SmbReconnectPolicy::default();
        policy.observe_unreadable(share, start);
        assert!(policy.try_begin(share, start + SMB_RECONNECT_GRACE));
        assert!(!policy.finish(share, start + SMB_RECONNECT_GRACE, true));

        let next_outage = start + Duration::from_secs(600);
        policy.observe_unreadable(share, next_outage);
        assert!(!policy.try_begin(share, next_outage));
        assert!(policy.try_begin(share, next_outage + SMB_RECONNECT_GRACE));
    }

    #[test]
    fn bounded_probe_times_out_and_refuses_a_second_read_of_the_same_path() {
        let key = PathBuf::from("/bounded-probe-test/stalled-share");
        let (release, stalled) = mpsc::channel::<()>();
        let result = bounded_probe(key.clone(), Duration::from_millis(50), move |_| {
            let _ = stalled.recv();
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);

        let refused = bounded_probe(key.clone(), Duration::from_millis(50), |_| -> std::io::Result<()> {
            panic!("a second read must not start while the first is stalled")
        });
        assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::TimedOut);

        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match bounded_probe(key.clone(), Duration::from_secs(1), |_| Ok(())) {
                Ok(()) => break,
                Err(error) if Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("the released read should clear the path: {error}"),
            }
        }
    }
}

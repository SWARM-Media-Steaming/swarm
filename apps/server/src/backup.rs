//! Encrypted backup & restore for the media server (issue #566).
//!
//! A backup packages the whole Tauri `app_data_dir` state (minus logs,
//! transcodes and migration leftovers) into one password-encrypted archive
//! (`.swarmbak`): a gzipped tarball encrypted with a password-derived key
//! (Argon2id → AES-256-GCM). Restoring on another machine reinstates the
//! same QUIC identity, HTTP CA, STUN/swarm link and paired-device rows, so
//! the new machine *takes over as the original server* — paired Fire TVs,
//! Roku devices and swarm membership keep working with no re-pairing.
//!
//! The GUI (`gui.rs` Tauri commands) and the headless `swarm-backup` CLI
//! (`src/bin/swarm_backup.rs`) are both thin wrappers over this module, so
//! the two paths always speak the same archive format.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};

/// Wire version of the archive format. Bumped only for breaking changes to
/// the layout below; readers accept any version and warn on mismatch (the
/// databases' own schema upgrades run at startup, so older backups upgrade
/// naturally).
pub const BACKUP_FORMAT_VERSION: u32 = 1;

/// Magic prefix of every `.swarmbak` file: `SWARMBAK` + ASCII version digit.
pub const BACKUP_MAGIC: &[u8; 8] = b"SWARMBAK";

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;

/// One media root as recorded in the backup manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupMediaRoot {
    pub label: String,
    pub path: String,
    pub asset_type: String,
}

/// `manifest.json`: the first file in every archive, integrity-checked
/// before anything is restored.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    pub server_version: String,
    pub source_os: String,
    pub created_at_ms: i64,
    pub identity_fingerprint: String,
    pub media_roots: Vec<BackupMediaRoot>,
    /// `(archive path, hex SHA-256)` for every other file in the tarball.
    pub files: Vec<(String, String)>,
}

/// Secrets carried inside the encrypted archive (never on disk outside it
/// in the clear). Read from whichever store holds them — OS keyring or the
/// `0600` fallback files — and written back through `TokenStore` on import.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct BackupSecrets {
    #[serde(default)]
    stun_token: Option<String>,
    #[serde(default)]
    managed_swarm_claim: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(String),
    #[error("archive error: {0}")]
    Archive(String),
    #[error("wrong password or corrupted backup")]
    Auth,
    #[error("{0}")]
    Other(String),
}

/// Progress callback: `(done_bytes, total_bytes, label)`.
pub type ProgressCallback = dyn Fn(u64, u64, &str) + Send + Sync;

// ---------------------------------------------------------------------------
// Key derivation + envelope encryption
// ---------------------------------------------------------------------------

fn derive_key(password: &str, salt: &[u8]) -> Result<[u8; 32], BackupError> {
    if password.is_empty() {
        return Err(BackupError::Other("password must not be empty".to_string()));
    }
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| BackupError::Other(format!("key derivation failed: {e}")))?;
    Ok(key)
}

fn encrypt_envelope(plaintext: &[u8], password: &str) -> Result<Vec<u8>, BackupError> {
    let mut salt = [0u8; SALT_LEN];
    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce_bytes);
    let key = derive_key(password, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key).expect("32-byte key");
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|e| BackupError::Other(format!("encryption failed: {e}")))?;
    let mut out = Vec::with_capacity(8 + SALT_LEN + NONCE_LEN + ciphertext.len());
    out.extend_from_slice(BACKUP_MAGIC);
    out.push(b'1');
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_envelope(envelope: &[u8], password: &str) -> Result<Vec<u8>, BackupError> {
    if envelope.len() < 9 + SALT_LEN + NONCE_LEN || &envelope[..8] != BACKUP_MAGIC {
        return Err(BackupError::Archive(
            "not a SWARM backup file".to_string(),
        ));
    }
    if envelope[8] != b'1' {
        return Err(BackupError::Archive(format!(
            "unsupported backup format version '{}'",
            envelope[8] as char
        )));
    }
    let salt = &envelope[9..9 + SALT_LEN];
    let nonce = &envelope[9 + SALT_LEN..9 + SALT_LEN + NONCE_LEN];
    let ciphertext = &envelope[9 + SALT_LEN + NONCE_LEN..];
    let key = derive_key(password, salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key).expect("32-byte key");
    cipher
        .decrypt(Nonce::from_slice(nonce), ciphertext)
        .map_err(|_| BackupError::Auth)
}

// ---------------------------------------------------------------------------
// Database snapshots
// ---------------------------------------------------------------------------

/// Consistent snapshot of a live SQLite database via `VACUUM INTO` — never a
/// raw copy of the live file plus WAL, which would be corrupt under write
/// load (e.g. a scan or transcription running mid-backup).
async fn snapshot_db(path: &Path, dest: &Path) -> Result<(), BackupError> {
    if !path.exists() {
        return Ok(());
    }
    let url = format!("sqlite://{}", path.display());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .map_err(|e| BackupError::Db(format!("open {}: {e}", path.display())))?;
    // `VACUUM INTO` takes a string literal, not a bound parameter — escape
    // single quotes (Windows paths never contain them, but be safe).
    let dest_sql = dest.display().to_string().replace('\'', "''");
    sqlx::query(&format!("VACUUM INTO '{dest_sql}'"))
        .execute(&pool)
        .await
        .map_err(|e| BackupError::Db(format!("snapshot {}: {e}", path.display())))?;
    pool.close().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// File collection
// ---------------------------------------------------------------------------

/// Small, always-included single files relative to the data dir.
const ALWAYS_FILES: &[&str] = &[
    "settings.json",
    "device-cert.pem",
    "device-key.pem",
    "machine-id",
];

/// Optional single-file secrets fallbacks (may not exist).
const OPTIONAL_FILES: &[&str] = &["stun-token", "managed-swarm-claim"];

/// Optional directories included best-effort (rebuildable, but large).
const OPTIONAL_DIRS: &[&str] = &["http_ca", "artwork-cache", "models"];

/// Subtrees never included in a backup.
fn excluded_dir_name(name: &str) -> bool {
    matches!(
        name,
        "logs" | "transcodes" | "subtitles" | "thumbnails" | ".swarm-thumbnails"
    )
}

fn is_excluded_file(name: &str) -> bool {
    if name.starts_with("library.sqlite.pre-") {
        return true;
    }
    if name == "stun-link.json" {
        return true;
    }
    // Live SQLite sidecars are never copied raw — snapshots cover them.
    if name.ends_with("-wal") || name.ends_with("-shm") || name.ends_with("-journal") {
        return true;
    }
    false
}

fn sha256_file(path: &Path) -> Result<String, BackupError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn collect_dir(dir: &Path, prefix: &str, out: &mut Vec<(PathBuf, String)>) -> Result<(), BackupError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            if excluded_dir_name(&name) {
                continue;
            }
            // Skip symlinks that escape the data dir.
            collect_dir(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if file_type.is_file() {
            if is_excluded_file(&name) {
                continue;
            }
            out.push((entry.path(), format!("{prefix}{name}")));
        }
    }
    Ok(())
}

/// Read the STUN + managed-swarm secrets from whichever store holds them.
/// `fingerprint` scopes the OS-keyring entries; the two fallback files are
/// consulted the same way `ServerCore` consults them at runtime.
fn read_secrets(data_dir: &Path, fingerprint: &str) -> BackupSecrets {
    let mut secrets = BackupSecrets::default();
    for (service, fallback, slot) in [
        (
            "swarm-server",
            "stun-token",
            &mut secrets.stun_token as &mut Option<String>,
        ),
        (
            "swarm-server-managed-owner",
            "managed-swarm-claim",
            &mut secrets.managed_swarm_claim as &mut Option<String>,
        ),
    ] {
        let fallback_path = data_dir.join(fallback);
        let store = match swarm_stun_client::TokenStore::new(service, fingerprint, fallback_path) {
            Ok(store) => store,
            Err(_) => continue,
        };
        if let Ok(token) = store.load() {
            *slot = token;
        }
    }
    secrets
}

/// Write restored secrets into this machine's token store (OS keyring when
/// available, else the `0600` fallback files — `TokenStore::save` already
/// implements that fallback). `file_only` forces the fallback-file path,
/// matching `TokenStoreMode::FileOnly`.
fn write_secrets(
    data_dir: &Path,
    fingerprint: &str,
    secrets: &BackupSecrets,
    file_only: bool,
) -> Result<(), BackupError> {
    for (service, fallback, token) in [
        ("swarm-server", "stun-token", &secrets.stun_token),
        (
            "swarm-server-managed-owner",
            "managed-swarm-claim",
            &secrets.managed_swarm_claim,
        ),
    ] {
        let Some(token) = token else { continue };
        let fallback_path = data_dir.join(fallback);
        let store = if file_only {
            swarm_stun_client::TokenStore::file_only(fallback_path)
        } else {
            swarm_stun_client::TokenStore::new(service, fingerprint, fallback_path)
                .map_err(|e| BackupError::Other(format!("token store: {e}")))?
        };
        store
            .save(token)
            .map_err(|e| BackupError::Other(format!("save {service} secret: {e}")))?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_owner_only(_path: &Path) {}

// ---------------------------------------------------------------------------
// Backup
// ---------------------------------------------------------------------------

/// Current identity fingerprint for `data_dir`, for callers outside this
/// module (retire path when no core is running).
pub fn inspect_fingerprint(data_dir: &Path) -> String {
    read_fingerprint(data_dir)
}

/// Fingerprint recorded in the manifest: the QUIC identity TVs pin.
fn read_fingerprint(data_dir: &Path) -> String {
    let cert_file = data_dir.join("device-cert.pem");
    let Ok(pem) = std::fs::read_to_string(&cert_file) else {
        return String::new();
    };
    let Some(body) = pem
        .split_once("-----BEGIN CERTIFICATE-----")
        .and_then(|(_, rest)| rest.split_once("-----END CERTIFICATE-----"))
        .map(|(body, _)| body)
    else {
        return String::new();
    };
    let cleaned: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let Some(der) = base64_decode(&cleaned) else {
        return String::new();
    };
    hex::encode(Sha256::digest(&der))
}

/// Minimal base64 decoder (PEM bodies only) — avoids a new dependency for a
/// single manifest field.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u8 = 0;
    for ch in input.chars() {
        let value = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            '=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            // Drop the consumed byte so the accumulator can't overflow.
            buffer &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

fn read_media_roots_for_manifest(data_dir: &Path) -> Vec<BackupMediaRoot> {
    let settings_path = data_dir.join("settings.json");
    let Ok(text) = std::fs::read_to_string(&settings_path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    value
        .get("media_roots")
        .and_then(|roots| roots.as_array())
        .map(|roots| {
            roots
                .iter()
                .map(|root| BackupMediaRoot {
                    label: root
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    path: root
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    asset_type: root
                        .get("asset_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mixed")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Create an encrypted backup of `data_dir` at `out_path`.
///
/// The server core may keep running: both SQLite databases are snapshotted
/// with `VACUUM INTO`, never copied live. Large optional trees
/// (`artwork-cache`, `models`) report progress through `on_progress`.
pub async fn create_backup(
    data_dir: &Path,
    out_path: &Path,
    password: &str,
    on_progress: Option<&ProgressCallback>,
) -> Result<BackupManifest, BackupError> {
    if password.is_empty() {
        return Err(BackupError::Other("password must not be empty".to_string()));
    }
    let staging = tempfile::Builder::new()
        .prefix("swarm-backup-")
        .tempdir()
        .map_err(|e| BackupError::Other(format!("staging dir: {e}")))?;

    // Consistent database snapshots (safe while the server runs).
    let library_snapshot = staging.path().join("library.sqlite");
    snapshot_db(&data_dir.join("library.sqlite"), &library_snapshot).await?;
    let state_snapshot = staging.path().join("server-state.sqlite");
    snapshot_db(&data_dir.join("server-state.sqlite"), &state_snapshot).await?;

    // Assemble the file list: snapshots + small files + optional trees.
    let mut staged: Vec<(PathBuf, String)> = Vec::new();
    if library_snapshot.exists() {
        staged.push((library_snapshot, "library.sqlite".to_string()));
    }
    if state_snapshot.exists() {
        staged.push((state_snapshot, "server-state.sqlite".to_string()));
    }
    for name in ALWAYS_FILES {
        let path = data_dir.join(name);
        if path.is_file() {
            staged.push((path, name.to_string()));
        }
    }
    for name in OPTIONAL_FILES {
        let path = data_dir.join(name);
        if path.is_file() {
            staged.push((path, name.to_string()));
        }
    }
    for dir_name in OPTIONAL_DIRS {
        let dir = data_dir.join(dir_name);
        if dir.is_dir() {
            collect_dir(&dir, &format!("{dir_name}/"), &mut staged)?;
        }
    }
    // Secrets from the live token store (keyring or fallback files).
    let fingerprint_hint = read_fingerprint(data_dir);
    let secrets = read_secrets(data_dir, &fingerprint_hint);
    let secrets_json = serde_json::to_vec_pretty(&secrets)
        .map_err(|e| BackupError::Other(format!("encode secrets: {e}")))?;
    let secrets_path = staging.path().join("secrets.json");
    std::fs::write(&secrets_path, &secrets_json)?;
    staged.push((secrets_path, "secrets.json".to_string()));

    // Checksums + manifest (manifest itself is checksummed implicitly: it is
    // covered by the archive's authenticated encryption).
    let mut file_entries: Vec<(String, String)> = Vec::new();
    let mut total_bytes: u64 = 0;
    for (path, _) in &staged {
        total_bytes += path.metadata().map(|m| m.len()).unwrap_or(0);
    }
    let mut done_bytes: u64 = 0;
    for (path, archive_path) in &staged {
        let checksum = sha256_file(path)?;
        done_bytes += path.metadata().map(|m| m.len()).unwrap_or(0);
        if let Some(cb) = on_progress {
            cb(done_bytes, total_bytes, archive_path);
        }
        file_entries.push((archive_path.clone(), checksum));
    }
    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        source_os: std::env::consts::OS.to_string(),
        created_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
        identity_fingerprint: fingerprint_hint,
        media_roots: read_media_roots_for_manifest(data_dir),
        files: file_entries,
    };
    let manifest_json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| BackupError::Other(format!("encode manifest: {e}")))?;
    let manifest_path = staging.path().join("manifest.json");
    std::fs::write(&manifest_path, &manifest_json)?;

    // Tar + gzip, then encrypt the whole thing.
    let mut tarball: Vec<u8> = Vec::new();
    {
        let encoder = flate2::write::GzEncoder::new(&mut tarball, flate2::Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(manifest_json.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, "manifest.json", &manifest_json[..])
            .map_err(|e| BackupError::Archive(format!("tar manifest: {e}")))?;
        for (path, archive_path) in &staged {
            tar.append_path_with_name(path, archive_path)
                .map_err(|e| BackupError::Archive(format!("tar {archive_path}: {e}")))?;
        }
        let encoder = tar
            .into_inner()
            .map_err(|e| BackupError::Archive(format!("finish tar: {e}")))?;
        encoder
            .finish()
            .map_err(|e| BackupError::Archive(format!("finish gzip: {e}")))?;
    }
    let envelope = encrypt_envelope(&tarball, password)?;
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(out_path, &envelope)?;
    restrict_owner_only(out_path);
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// Inspect + restore
// ---------------------------------------------------------------------------

/// Read just the manifest from an archive (decrypts + verifies
/// authentication, but touches nothing on disk). Wrong password or tampering
/// fails here, before any restore work begins.
pub fn inspect_backup(archive_path: &Path, password: &str) -> Result<BackupManifest, BackupError> {
    let envelope = std::fs::read(archive_path)?;
    let tarball = decrypt_envelope(&envelope, password)?;
    let gz = flate2::read::GzDecoder::new(&tarball[..]);
    let mut tar = tar::Archive::new(gz);
    let mut manifest_json: Option<Vec<u8>> = None;
    for entry in tar
        .entries()
        .map_err(|e| BackupError::Archive(format!("read tar: {e}")))?
    {
        let mut entry = entry.map_err(|e| BackupError::Archive(format!("read tar: {e}")))?;
        let path = entry
            .path()
            .map_err(|e| BackupError::Archive(format!("entry path: {e}")))?
            .to_string_lossy()
            .to_string();
        if path == "manifest.json" {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| BackupError::Archive(format!("read manifest: {e}")))?;
            manifest_json = Some(buf);
            break;
        }
    }
    let manifest_json =
        manifest_json.ok_or_else(|| BackupError::Archive("manifest.json missing".to_string()))?;
    serde_json::from_slice(&manifest_json)
        .map_err(|e| BackupError::Archive(format!("parse manifest: {e}")))
}

/// Normalize a user-supplied root path for the current machine: translate
/// Windows drive-letter + backslash forms to the local convention so a Mac →
/// Windows (or reverse) round trip pastes cleanly.
pub fn normalize_root_path(raw: &str) -> String {
    let trimmed = raw.trim().to_string();
    #[cfg(windows)]
    {
        return trimmed.replace('/', "\\");
    }
    #[cfg(not(windows))]
    {
        // Accept a pasted Windows path gracefully: `C:\media` → `/media`,
        // `C:/media/movies` → `/media/movies`, backslashes → separators.
        let mut path = trimmed.replace('\\', "/");
        if path.len() >= 2 && path.as_bytes()[1] == b':' && path.as_bytes()[0].is_ascii_alphabetic()
        {
            path = path[2..].to_string();
        }
        // UNC `//server/share` stays valid on Unix mounts: keep a leading
        // double slash, collapse separator runs everywhere else.
        let unc_prefix = path.starts_with("//") && !path.starts_with("///");
        let mut rest = if unc_prefix {
            path[2..].to_string()
        } else {
            path.clone()
        };
        while rest.contains("//") {
            rest = rest.replace("//", "/");
        }
        path = if unc_prefix {
            format!("//{rest}")
        } else {
            rest
        };
        if path.is_empty() {
            return trimmed;
        }
        path
    }
}

/// Rewrite stored absolute paths after a root remap:
/// - `settings.json` media-root entries (path, and label when it changed)
/// - absolute `subtitle_tracks.file_path` values under a moved root
/// - absolute `scan_manifest.absolute_path` values under a moved root
/// - `{old_label}/`-prefixed `relative_path` values when a label changed
///   (multi-root installs prefix on-disk keys with the label)
async fn remap_database_paths(
    library_db: &Path,
    old_roots: &[BackupMediaRoot],
    new_roots: &HashMap<String, String>,
    new_labels: &HashMap<String, String>,
) -> Result<(), BackupError> {
    if !library_db.exists() {
        return Ok(());
    }
    {
        let url = format!("sqlite://{}", library_db.display());
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .map_err(|e| BackupError::Db(format!("open restored library: {e}")))?;
        if !table_exists(&pool, "subtitle_tracks").await?
            || !table_exists(&pool, "library_entries").await?
        {
            // Not a library database (e.g. a bare fixture) — nothing
            // path-like to rewrite.
            pool.close().await;
            return Ok(());
        }
        for old in old_roots {
            let old_path = old.path.trim_end_matches(['/', '\\']).to_string();
            let new_path = new_roots
                .get(&old.label)
                .map(|s| s.trim_end_matches(['/', '\\']).to_string())
                .unwrap_or_else(|| old_path.clone());
            if new_path != old_path && !old_path.is_empty() {
                let old_slash = format!("{old_path}/");
                let new_slash = format!("{new_path}/");
                // Absolute subtitle sidecar paths (Whisper/OpenSubtitles
                // tracks live next to the media, so they move with the root).
                sqlx::query(
                    "UPDATE subtitle_tracks SET file_path = ? || SUBSTR(file_path, ?)
                     WHERE file_path = ? OR file_path LIKE ? ESCAPE '\\'",
                )
                .bind(&new_path)
                .bind((old_path.len() + 1) as i64)
                .bind(&old_path)
                .bind(escape_like(&old_slash).to_string() + "%")
                .execute(&pool)
                .await
                .map_err(|e| BackupError::Db(format!("remap subtitle paths: {e}")))?;
                // Scan-manifest absolute paths (reconciled on next scan, but
                // keep them truthful so the first scan is incremental).
                if !table_exists(&pool, "scan_manifest").await? {
                    // Older databases predate the scan manifest — nothing to do.
                } else {
                    sqlx::query(
                        "UPDATE scan_manifest SET absolute_path = ? || SUBSTR(absolute_path, ?)
                         WHERE absolute_path = ? OR absolute_path LIKE ? ESCAPE '\\'",
                    )
                    .bind(&new_path)
                    .bind((old_path.len() + 1) as i64)
                    .bind(&old_path)
                    .bind(escape_like(&old_slash).to_string() + "%")
                    .execute(&pool)
                    .await
                    .map_err(|e| BackupError::Db(format!("remap scan_manifest: {e}")))?;
                }
                // Windows ↔ Unix separator variant of the same prefix.
                let alt_old = swapped_separators(&old_path);
                if alt_old != old_path {
                    let alt_old_slash = format!("{alt_old}/");
                    let _ = sqlx::query(
                        "UPDATE subtitle_tracks SET file_path = ? || SUBSTR(file_path, ?)
                         WHERE file_path = ? OR file_path LIKE ? ESCAPE '\\'",
                    )
                    .bind(&new_slash)
                    .bind((alt_old.len() + 1) as i64)
                    .bind(&alt_old)
                    .bind(escape_like(&alt_old_slash).to_string() + "%")
                    .execute(&pool)
                    .await;
                }
            }
            // Label renames: rewrite `{old_label}/` prefixes.
            if let Some(new_label) = new_labels.get(&old.label) {
                if new_label != &old.label && !old.label.is_empty() {
                    let old_prefix = format!("{}/", old.label);
                    let new_prefix = format!("{new_label}/");
                    for (table, column) in [
                        ("library_entries", "relative_path"),
                        ("scan_manifest", "relative_path"),
                        ("deleted_library_entries", "relative_path"),
                    ] {
                        if !table_exists(&pool, table).await? {
                            continue;
                        }
                        sqlx::query(&format!(
                            "UPDATE {table} SET {column} = ? || SUBSTR({column}, ?)
                             WHERE {column} LIKE ? ESCAPE '\\'"
                        ))
                        .bind(&new_prefix)
                        .bind((old_prefix.len() + 1) as i64)
                        .bind(escape_like(&old_prefix).to_string() + "%")
                        .execute(&pool)
                        .await
                        .map_err(|e| BackupError::Db(format!("remap {table}: {e}")))?;
                    }
                }
            }
        }
        pool.close().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::base64_decode;

    #[test]
    fn base64_decoder_handles_a_realistic_pem_body() {
        // "Hello world", plus padding and a long input (accumulator overflow
        // if consumed bytes aren't dropped).
        assert_eq!(
            base64_decode("SGVsbG8gd29ybGQ=").unwrap(),
            b"Hello world".to_vec()
        );
        let long = "QUJD".repeat(100);
        assert_eq!(base64_decode(&long).unwrap(), b"ABC".repeat(100));
        assert!(base64_decode("!!!").is_none());
        // Whitespace never reaches the decoder (callers strip it), but a
        // padded tail must stop cleanly.
        assert_eq!(base64_decode("TQ==").unwrap(), b"M".to_vec());
    }
}

async fn table_exists(
    pool: &sqlx::sqlite::SqlitePool,
    table: &str,
) -> Result<bool, BackupError> {
    sqlx::query_scalar("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name=?")
        .bind(table)
        .fetch_one(pool)
        .await
        .map_err(|e| BackupError::Db(format!("schema check: {e}")))
}

fn escape_like(prefix: &str) -> String {
    prefix
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn swapped_separators(path: &str) -> String {
    if path.contains('\\') {
        path.replace('\\', "/")
    } else {
        path.replace('/', "\\")
    }
}

/// Options for [`restore_backup`].
#[derive(Debug, Clone, Default)]
pub struct RestoreOptions {
    /// `label -> new path` remaps (paths are normalized for this OS).
    pub root_map: HashMap<String, String>,
    /// `old label -> new label` renames (rare; same count/order kept).
    pub label_map: HashMap<String, String>,
    /// Force fallback-file secret storage instead of the OS keyring.
    pub file_only_secrets: bool,
    /// Skip the automatic rollback safety copy (tests only).
    pub skip_safety_copy: bool,
}

/// Restore `archive_path` over `data_dir`, replacing everything.
///
/// Safety: the archive is fully decrypted and checksum-verified into a
/// staging dir *before* the live data dir is touched — a wrong password or
/// tampered archive leaves the target untouched. Unless `skip_safety_copy`,
/// the current data dir is first copied aside next to itself as
/// `<data_dir>.pre-restore-<timestamp>` for rollback.
///
/// Returns the manifest plus the post-remap media roots.
pub async fn restore_backup(
    archive_path: &Path,
    password: &str,
    data_dir: &Path,
    options: &RestoreOptions,
    on_progress: Option<&ProgressCallback>,
) -> Result<(BackupManifest, Vec<BackupMediaRoot>), BackupError> {
    // 1-3. Decrypt, unpack and verify into a temp staging dir (the target is
    // untouched until step 4, so a wrong password or tampered archive leaves
    // it exactly as it was).
    let staged = stage_restore(archive_path, password, None, on_progress).await?;
    apply_staged_restore(&staged, data_dir, options, on_progress).await
}

/// Filename (inside the pending dir) holding the restore options.
pub const PENDING_OPTIONS_FILE: &str = "restore-options.json";

/// Decrypt + unpack + checksum-verify `archive_path` into a staging dir.
///
/// With `pending_dir = None` the staging dir is temporary (used by the
/// immediate [`restore_backup`] path). With `Some(dir)` the verified tree is
/// left on disk at `dir` together with `restore-options.json` (written by
/// [`write_pending_options`]) so a later [`apply_staged_restore`] — e.g. on
/// the next app launch, after the running core is gone — can finish the job.
/// The live data dir is never touched here.
pub async fn stage_restore(
    archive_path: &Path,
    password: &str,
    pending_dir: Option<&Path>,
    on_progress: Option<&ProgressCallback>,
) -> Result<StagedRestore, BackupError> {
    let envelope = std::fs::read(archive_path)?;
    let tarball = decrypt_envelope(&envelope, password)?;
    let staging: StagedRestore = match pending_dir {
        Some(dir) => {
            if dir.exists() {
                std::fs::remove_dir_all(dir)?;
            }
            std::fs::create_dir_all(dir)?;
            StagedRestore::persistent(dir.to_path_buf())
        }
        None => StagedRestore::temp(
            tempfile::Builder::new()
                .prefix("swarm-restore-")
                .tempdir()
                .map_err(|e| BackupError::Other(format!("staging dir: {e}")))?,
        ),
    };
    let gz = flate2::read::GzDecoder::new(&tarball[..]);
    let mut tar = tar::Archive::new(gz);
    tar.unpack(staging.path())
        .map_err(|e| BackupError::Archive(format!("unpack: {e}")))?;

    let manifest_data = std::fs::read(staging.path().join("manifest.json"))
        .map_err(|_| BackupError::Archive("manifest.json missing".to_string()))?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_data)
        .map_err(|e| BackupError::Archive(format!("parse manifest: {e}")))?;
    // Reject path traversal in entry names before touching the target.
    for (name, _) in &manifest.files {
        if name.contains("..") || name.starts_with('/') || name.starts_with('\\') {
            return Err(BackupError::Archive(format!("unsafe entry: {name}")));
        }
    }
    let total = manifest.files.len() as u64;
    for (i, (name, expected)) in manifest.files.iter().enumerate() {
        let bytes = std::fs::read(staging.path().join(name))
            .map_err(|e| BackupError::Archive(format!("missing {name}: {e}")))?;
        let actual = hex::encode(Sha256::digest(&bytes));
        if &actual != expected {
            return Err(BackupError::Auth);
        }
        if let Some(cb) = on_progress {
            cb(i as u64 + 1, total, name);
        }
    }
    Ok(staging.with_manifest(manifest))
}

/// A verified, unpacked backup waiting to be applied over a data dir.
pub struct StagedRestore {
    dir: PathBuf,
    _temp: Option<tempfile::TempDir>,
    manifest: Option<BackupManifest>,
}

impl StagedRestore {
    fn persistent(dir: PathBuf) -> Self {
        Self {
            dir,
            _temp: None,
            manifest: None,
        }
    }
    fn temp(temp: tempfile::TempDir) -> Self {
        Self {
            dir: temp.path().to_path_buf(),
            _temp: Some(temp),
            manifest: None,
        }
    }
    fn with_manifest(mut self, manifest: BackupManifest) -> Self {
        self.manifest = Some(manifest);
        self
    }
    /// Reopen an already-verified persistent staging dir (e.g. after the
    /// restart that follows `backup_restore` while a core was running).
    pub fn from_pending(pending_dir: &Path) -> Result<Self, BackupError> {
        let manifest_data = std::fs::read(pending_dir.join("manifest.json"))
            .map_err(|_| BackupError::Archive("pending restore is missing manifest.json".to_string()))?;
        let manifest: BackupManifest = serde_json::from_slice(&manifest_data)
            .map_err(|e| BackupError::Archive(format!("parse manifest: {e}")))?;
        Ok(Self {
            dir: pending_dir.to_path_buf(),
            _temp: None,
            manifest: Some(manifest),
        })
    }
    pub fn path(&self) -> &Path {
        &self.dir
    }
    pub fn manifest(&self) -> &BackupManifest {
        self.manifest.as_ref().expect("staged without manifest")
    }
}

/// Persist the restore options alongside a persistent staged restore so the
/// next launch can apply them without further user input.
pub fn write_pending_options(
    pending_dir: &Path,
    options: &RestoreOptions,
) -> Result<(), BackupError> {
    let json = serde_json::json!({
        "root_map": options.root_map,
        "label_map": options.label_map,
        "file_only_secrets": options.file_only_secrets,
    });
    std::fs::write(
        pending_dir.join(PENDING_OPTIONS_FILE),
        serde_json::to_vec_pretty(&json)
            .map_err(|e| BackupError::Other(format!("encode options: {e}")))?,
    )?;
    Ok(())
}

/// Read back options written by [`write_pending_options`].
pub fn read_pending_options(pending_dir: &Path) -> Option<RestoreOptions> {
    let bytes = std::fs::read(pending_dir.join(PENDING_OPTIONS_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    Some(RestoreOptions {
        root_map: value
            .get("root_map")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        label_map: value
            .get("label_map")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        file_only_secrets: value
            .get("file_only_secrets")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        skip_safety_copy: false,
    })
}

/// Apply a verified [`StagedRestore`] over `data_dir`, replacing everything.
///
/// This is the destructive half of [`restore_backup`]: it runs only after
/// the archive decrypted and checksum-verified cleanly. Unless
/// `skip_safety_copy`, the current data dir is first copied aside next to
/// itself as `<data_dir>.pre-restore-<timestamp>` for rollback. A `retired`
/// marker from [`retire_server`] is cleared: an import is a fresh takeover.
pub async fn apply_staged_restore(
    staged: &StagedRestore,
    data_dir: &Path,
    options: &RestoreOptions,
    on_progress: Option<&ProgressCallback>,
) -> Result<(BackupManifest, Vec<BackupMediaRoot>), BackupError> {
    let manifest = staged.manifest().clone();
    let secrets: BackupSecrets = std::fs::read(staged.path().join("secrets.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let _ = on_progress;

    // 4. Safety copy of the current install (rollback), then replace.
    if !options.skip_safety_copy && data_dir.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup_path = data_dir.with_extension(format!("pre-restore-{stamp}"));
        copy_dir_recursive(data_dir, &backup_path)?;
    }
    // No merge mode: replace everything. Clear the data dir (the safety
    // copy above already preserves rollback next to it) so stale files from
    // the previous install can never linger beside the imported identity.
    // Manifest names are archive-relative and traversal-checked in
    // `stage_restore`, so anything present but not in the archive is stale.
    if data_dir.exists() {
        let stale: Vec<PathBuf> = std::fs::read_dir(data_dir)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|entry| entry.path())
            .collect();
        for path in stale {
            let file_type = std::fs::symlink_metadata(&path)?.file_type();
            if file_type.is_dir() && !file_type.is_symlink() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
    } else {
        std::fs::create_dir_all(data_dir)?;
    }
    // Copy staged files over the data dir (skip manifest/secrets metadata
    // and the pending-restore options file).
    for (name, _) in &manifest.files {
        if name == "secrets.json" {
            continue;
        }
        let src = staged.path().join(name);
        let dest = data_dir.join(name);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dest)?;
    }
    // Owner-only permissions on restored identity + secret material (Unix).
    for name in [
        "device-key.pem",
        "stun-token",
        "managed-swarm-claim",
        "settings.json",
    ] {
        let path = data_dir.join(name);
        if path.exists() {
            restrict_owner_only(&path);
        }
    }
    if let Ok(entries) = std::fs::read_dir(data_dir.join("http_ca")) {
        for entry in entries.flatten() {
            restrict_owner_only(&entry.path());
        }
    }

    // 5. Root remap: settings.json + stored absolute paths.
    let new_roots = apply_root_remap(data_dir, &manifest, options)?;

    // 6. Path rewrites inside the restored library database.
    remap_database_paths(
        &data_dir.join("library.sqlite"),
        &manifest.media_roots,
        &options.root_map,
        &options.label_map,
    )
    .await?;

    // 7. Secrets into this machine's token store.
    write_secrets(
        data_dir,
        &manifest.identity_fingerprint,
        &secrets,
        options.file_only_secrets,
    )?;

    Ok((manifest, new_roots))
}

/// Rewrite `settings.json` roots per the remap; returns the effective roots.
fn apply_root_remap(
    data_dir: &Path,
    manifest: &BackupManifest,
    options: &RestoreOptions,
) -> Result<Vec<BackupMediaRoot>, BackupError> {
    let settings_path = data_dir.join("settings.json");
    let text = std::fs::read_to_string(&settings_path).unwrap_or_else(|_| "{}".to_string());
    let mut value: serde_json::Value =
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    let mut effective = manifest.media_roots.clone();
    if let Some(roots) = value.get_mut("media_roots").and_then(|v| v.as_array_mut()) {
        for root in roots.iter_mut() {
            let label = root
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if let Some(new_path) = options.root_map.get(&label) {
                let normalized = normalize_root_path(new_path);
                root["path"] = serde_json::Value::String(normalized.clone());
                if let Some(entry) = effective.iter_mut().find(|r| r.label == label) {
                    entry.path = normalized;
                }
            }
            if let Some(new_label) = options.label_map.get(&label) {
                root["label"] = serde_json::Value::String(new_label.clone());
                if let Some(entry) = effective.iter_mut().find(|r| r.label == label) {
                    entry.label = new_label.clone();
                }
            }
        }
    }
    let updated = serde_json::to_string_pretty(&value)
        .map_err(|e| BackupError::Other(format!("encode settings: {e}")))?;
    std::fs::write(&settings_path, updated)?;
    Ok(effective)
}

fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<(), BackupError> {
    std::fs::create_dir_all(dest)?;
    let mut entries: Vec<_> = std::fs::read_dir(src)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let file_type = entry.file_type()?;
        let dest_path = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}

/// Media-root health check after import: which roots are reachable.
pub fn check_roots_health(roots: &[BackupMediaRoot]) -> Vec<(String, String, bool)> {
    roots
        .iter()
        .map(|root| {
            let reachable = Path::new(&root.path).is_dir();
            (root.label.clone(), root.path.clone(), reachable)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Retire + run markers
// ---------------------------------------------------------------------------

/// Marker written by "Retire this server": `core()` refuses to start while
/// it exists, so a retired machine can never serve the same identity again.
pub fn retired_marker(data_dir: &Path) -> PathBuf {
    data_dir.join("retired")
}

/// Sibling dir holding a verified restore waiting for the next launch (used
/// when the core is already running and files can't be replaced safely).
pub fn pending_dir(data_dir: &Path) -> PathBuf {
    data_dir.with_extension("restore-pending")
}

/// Mark this install retired: forget the STUN + managed-swarm secrets from
/// both the OS keyring and the fallback files, then write the marker. The
/// caller also drops the swarm link first (see `backup_retire` in gui.rs) so
/// the old machine leaves STUN/swarms immediately, not just on next launch.
pub fn retire_server(data_dir: &Path, fingerprint: &str) -> Result<(), BackupError> {
    for (service, fallback) in [
        ("swarm-server", "stun-token"),
        ("swarm-server-managed-owner", "managed-swarm-claim"),
    ] {
        let fallback_path = data_dir.join(fallback);
        if let Ok(store) =
            swarm_stun_client::TokenStore::new(service, fingerprint, fallback_path.clone())
        {
            let _ = store.delete();
        }
        // The keyring entry may live on even if `delete` hit a backend
        // error — the fallback file must still go, and the retired marker
        // below keeps the core from starting regardless.
        let _ = std::fs::remove_file(&fallback_path);
    }
    std::fs::write(
        retired_marker(data_dir),
        "retired after backup; import a backup to take over again",
    )?;
    let _ = std::fs::remove_file(data_dir.join("server.lock"));
    Ok(())
}

/// Advisory run marker: the GUI writes its pid here once the core is up so
/// the headless `swarm-backup restore` can refuse while the server owns the
/// data dir. Stale after a crash — the CLI treats a dead pid (or a pid that
/// no longer looks like this app) as absent.
pub fn write_server_lock(data_dir: &Path) {
    let _ = std::fs::write(
        data_dir.join("server.lock"),
        std::process::id().to_string(),
    );
}

/// True when the pid recorded in `server.lock` still looks like a running
/// SWARM server. Anything else (no file, unparsable, dead pid, foreign
/// process) means restore may proceed.
pub fn server_lock_held(data_dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(data_dir.join("server.lock")) else {
        return false;
    };
    let Ok(pid) = text.trim().parse::<u32>() else {
        return false;
    };
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]), true);
    let Some(process_) = system.process(sysinfo::Pid::from_u32(pid)) else {
        return false;
    };
    let name = process_.name().to_string_lossy().to_lowercase();
    name.contains("swarm")
}

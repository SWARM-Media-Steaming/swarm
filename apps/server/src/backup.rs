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

mod remap;

use sqlx::Connection;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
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
pub(crate) struct BackupSecrets {
    #[serde(default)]
    stun_token: Option<String>,
    #[serde(default)]
    managed_swarm_claim: Option<String>,
    #[serde(default)]
    platform_link: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(String),
    #[error("database error: {0}")]
    Sqlite(#[from] sqlx::Error),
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
        return Err(BackupError::Archive("not a SWARM backup file".to_string()));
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
pub(crate) async fn snapshot_db(path: &Path, dest: &Path) -> Result<(), BackupError> {
    if !path.exists() {
        return Ok(());
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let mut db = sqlx::SqliteConnection::connect_with(&options).await?;
    sqlx::query("VACUUM INTO ?")
        .bind(dest.to_string_lossy().as_ref())
        .execute(&mut db)
        .await?;
    db.close().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// File collection
// ---------------------------------------------------------------------------

/// Small, always-included single files relative to the data dir.
pub(crate) const ALWAYS_FILES: &[&str] = &[
    "settings.json",
    "device-cert.pem",
    "device-key.pem",
    "machine-id",
];

/// Optional single-file secrets fallbacks (may not exist).
const OPTIONAL_FILES: &[&str] = &["stun-token", "managed-swarm-claim"];

/// Optional directories included best-effort (rebuildable, but large).
pub(crate) const OPTIONAL_DIRS: &[&str] = &["http_ca", "artwork-cache", "models"];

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

pub(crate) fn sha256_file(path: &Path) -> Result<String, BackupError> {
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

pub(crate) fn collect_dir(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(PathBuf, String)>,
) -> Result<(), BackupError> {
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
fn backup_store(
    service: &str,
    fingerprint: &str,
    fallback: PathBuf,
    file_only: bool,
) -> Result<swarm_stun_client::TokenStore, BackupError> {
    if file_only || fingerprint.is_empty() {
        Ok(swarm_stun_client::TokenStore::file_only(fallback))
    } else {
        swarm_stun_client::TokenStore::new(service, fingerprint, fallback)
            .map_err(|e| BackupError::Other(format!("open {service} credential store: {e}")))
    }
}

pub(crate) fn read_secrets(
    data_dir: &Path,
    fingerprint: &str,
    file_only: bool,
) -> Result<BackupSecrets, BackupError> {
    let load = |service: &str, name: &str| {
        backup_store(service, fingerprint, data_dir.join(name), file_only)?
            .load_for_backup()
            .map_err(|e| BackupError::Other(format!("read {service} credential: {e}")))
    };
    Ok(BackupSecrets {
        stun_token: load("swarm-server", "stun-token")?,
        managed_swarm_claim: load("swarm-server-managed-owner", "managed-swarm-claim")?,
        platform_link: swarm_stun_client::TokenStore::file_only(
            data_dir.join(crate::platform::LINK_FILE),
        )
        .load_for_backup()
        .map_err(|error| BackupError::Other(format!("read platform registration: {error}")))?,
    })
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
        let store = backup_store(service, fingerprint, fallback_path, file_only)?;
        store
            .save(token)
            .map_err(|e| BackupError::Other(format!("save {service} secret: {e}")))?;
    }
    if let Some(link) = &secrets.platform_link {
        swarm_stun_client::TokenStore::file_only(data_dir.join(crate::platform::LINK_FILE))
            .save(link)
            .map_err(|error| {
                BackupError::Other(format!("restore platform registration: {error}"))
            })?;
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn restrict_owner_only(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
pub(crate) fn restrict_owner_only(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Backup
// ---------------------------------------------------------------------------

/// Current identity fingerprint for `data_dir`, for callers outside this
/// module (retire path when no core is running).
pub fn inspect_fingerprint(data_dir: &Path) -> String {
    read_fingerprint(data_dir)
}

/// Fingerprint recorded in the manifest: the QUIC identity TVs pin.
pub(crate) fn read_fingerprint(data_dir: &Path) -> String {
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

pub(crate) fn read_media_roots_for_manifest(data_dir: &Path) -> Vec<BackupMediaRoot> {
    let settings_path = data_dir.join("settings.json");
    let Ok(bytes) = std::fs::read(&settings_path) else {
        return Vec::new();
    };
    let text = swarm_core::text::decode(&bytes);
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
    create_backup_with_store(data_dir, out_path, password, on_progress, false).await
}

pub async fn create_backup_with_store(
    data_dir: &Path,
    out_path: &Path,
    password: &str,
    on_progress: Option<&ProgressCallback>,
    file_only: bool,
) -> Result<BackupManifest, BackupError> {
    if password.is_empty() {
        return Err(BackupError::Other("password must not be empty".to_string()));
    }
    if !data_dir.is_dir() {
        return Err(BackupError::Other(
            "server data directory is missing".into(),
        ));
    }
    let staging = private_tempdir(&std::env::temp_dir(), "swarm-backup-")?;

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
    for name in ALWAYS_FILES.iter().chain(OPTIONAL_FILES) {
        let path = data_dir.join(name);
        if path.is_file() {
            if path.is_symlink() {
                return Err(BackupError::Other(format!("unexpected link: {name}")));
            }
            staged.push((path, name.to_string()));
        }
    }
    for dir_name in OPTIONAL_DIRS {
        let dir = data_dir.join(dir_name);
        if dir.is_dir() && !dir.is_symlink() {
            collect_dir(&dir, &format!("{dir_name}/"), &mut staged)?;
        }
    }
    // Secrets from the live token store (keyring or fallback files).
    let fingerprint_hint = read_fingerprint(data_dir);
    let secrets = read_secrets(data_dir, &fingerprint_hint, file_only)?;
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
    for (path, archive_path) in &mut staged {
        if !allowed_entry(archive_path) {
            return Err(BackupError::Other(format!(
                "unsupported archive filename: {archive_path}"
            )));
        }
        let snapshot = staging.path().join(&*archive_path);
        let mut input = std::fs::File::open(&*path)?;
        let mut copy = if *path == snapshot {
            None
        } else {
            std::fs::create_dir_all(parent_dir(&snapshot))?;
            Some(std::fs::File::create_new(&snapshot)?)
        };
        let mut hash = Sha256::new();
        let mut buffer = [0; 65536];
        let mut reported = done_bytes;
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            if let Some(output) = &mut copy {
                output.write_all(&buffer[..n])?;
            }
            hash.update(&buffer[..n]);
            done_bytes += n as u64;
            if done_bytes - reported >= 4 * 1024 * 1024 {
                if let Some(cb) = on_progress {
                    cb(done_bytes, total_bytes, archive_path);
                }
                reported = done_bytes;
            }
        }
        if let Some(cb) = on_progress {
            cb(done_bytes, total_bytes, archive_path);
        }
        file_entries.push((archive_path.clone(), hex::encode(hash.finalize())));
        *path = snapshot;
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
        media_roots: read_media_roots_for_manifest(staging.path()),
        files: file_entries,
    };
    let manifest_json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| BackupError::Other(format!("encode manifest: {e}")))?;
    if let Some(cb) = on_progress {
        cb(done_bytes, total_bytes, "Compressing and encrypting");
    }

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
    let mut output = tempfile::NamedTempFile::new_in(parent_dir(out_path))?;
    output.write_all(&envelope)?;
    output.as_file().sync_all()?;
    output.persist(out_path).map_err(|e| e.error)?;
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

/// Options for [`restore_backup`].
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RestoreOptions {
    /// `label -> new path` remaps (paths are normalized for this OS).
    pub root_map: HashMap<String, String>,
    /// `old label -> new label` renames (rare; same count/order kept).
    pub label_map: HashMap<String, String>,
    /// Force fallback-file secret storage instead of the OS keyring.
    pub file_only_secrets: bool,
    /// Skip the automatic rollback safety copy (tests only).
    #[serde(skip)]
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

fn private_tempdir(parent: &Path, prefix: &str) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

pub(crate) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Only regular files from the backup inventory can become part of an install.
pub(crate) fn allowed_entry(name: &str) -> bool {
    if ALWAYS_FILES.contains(&name)
        || OPTIONAL_FILES.contains(&name)
        || matches!(
            name,
            "library.sqlite" | "server-state.sqlite" | "secrets.json"
        )
    {
        return true;
    }
    OPTIONAL_DIRS
        .iter()
        .any(|tree| portable_entry_in(name, tree))
}

/// Whether `name` is a plain relative path inside the directory `tree` on
/// every OS SWARM runs on.
pub(crate) fn portable_entry_in(name: &str, tree: &str) -> bool {
    name.split_once('/').is_some_and(|(first, _)| first == tree)
        && !name.contains(['\\', ':', '\0'])
        && name
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with(['.', ' ']))
}

fn regular_staged_file(dir: &Path, name: &str) -> Result<PathBuf, BackupError> {
    let mut path = dir.to_owned();
    for part in name.split('/') {
        path.push(part);
        if std::fs::symlink_metadata(&path)?.is_symlink() {
            return Err(BackupError::Archive(format!("unexpected link in {name}")));
        }
    }
    if !path.is_file() {
        return Err(BackupError::Archive(format!("missing file {name}")));
    }
    Ok(path)
}

pub struct StagedRestore {
    dir: PathBuf,
    _temp: Option<tempfile::TempDir>,
    manifest: BackupManifest,
}

impl StagedRestore {
    pub fn from_pending(pending_dir: &Path) -> Result<Self, BackupError> {
        if !std::fs::symlink_metadata(pending_dir)?.is_dir() {
            return Err(BackupError::Archive("invalid staging directory".into()));
        }
        let file = regular_staged_file(pending_dir, "manifest.json")?;
        let manifest: BackupManifest = serde_json::from_reader(std::fs::File::open(file)?)
            .map_err(|e| BackupError::Archive(format!("read manifest: {e}")))?;
        let mut names = HashSet::new();
        for (name, _) in &manifest.files {
            if !allowed_entry(name) || !names.insert(name) {
                return Err(BackupError::Archive(format!(
                    "invalid manifest entry: {name}"
                )));
            }
        }
        if !names.contains(&"secrets.json".to_owned()) {
            return Err(BackupError::Archive("missing credentials record".into()));
        }
        Ok(Self {
            dir: pending_dir.to_owned(),
            _temp: None,
            manifest,
        })
    }

    /// A tree whose every file the caller has already checked against
    /// `manifest` while writing it (moving a server between computers).
    pub(crate) fn received(dir: &Path, manifest: BackupManifest) -> Self {
        Self {
            dir: dir.to_owned(),
            _temp: None,
            manifest,
        }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
    pub fn manifest(&self) -> &BackupManifest {
        &self.manifest
    }

    fn publish(mut self, pending: &Path, options: &RestoreOptions) -> Result<Self, BackupError> {
        if pending.try_exists()? {
            return Err(BackupError::Other(
                "An import is already waiting for restart.".into(),
            ));
        }
        write_pending_options(&self.dir, options)?;
        std::fs::rename(&self.dir, pending)?;
        self.dir = pending.to_owned();
        Ok(self)
    }
}

fn unpack_verified(
    archive: &Path,
    password: &str,
    parent: &Path,
    progress: Option<&ProgressCallback>,
) -> Result<StagedRestore, BackupError> {
    let tarball = decrypt_envelope(&std::fs::read(archive)?, password)?;
    let temp = private_tempdir(parent, "swarm-restore-")?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&tarball[..]));
    let mut files = HashMap::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = std::str::from_utf8(&entry.path_bytes())
            .map_err(|_| BackupError::Archive("invalid filename".into()))?
            .to_owned();
        if !entry.header().entry_type().is_file()
            || !(name == "manifest.json" || allowed_entry(&name))
        {
            return Err(BackupError::Archive(format!(
                "invalid archive entry: {name}"
            )));
        }
        let path = temp.path().join(&name);
        std::fs::create_dir_all(parent_dir(&path))?;
        let mut output = std::fs::File::create_new(&path)?;
        let mut hash = Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
        }
        if name != "manifest.json" {
            files.insert(name, hex::encode(hash.finalize()));
        }
    }
    let mut staged = StagedRestore::from_pending(temp.path())?;
    let total = staged.manifest.files.len();
    if files.len() != total {
        return Err(BackupError::Auth);
    }
    for (i, (name, hash)) in staged.manifest.files.iter().enumerate() {
        if files.get(name) != Some(hash) {
            return Err(BackupError::Auth);
        }
        if let Some(cb) = progress {
            cb(i as u64 + 1, total as u64, name);
        }
    }
    staged._temp = Some(temp);
    Ok(staged)
}

pub async fn stage_restore(
    archive: &Path,
    password: &str,
    pending: Option<&Path>,
    progress: Option<&ProgressCallback>,
) -> Result<StagedRestore, BackupError> {
    if let Some(dir) = pending {
        let staged = unpack_verified(archive, password, parent_dir(dir), progress)?;
        return staged.publish(dir, &RestoreOptions::default());
    }
    unpack_verified(archive, password, &std::env::temp_dir(), progress)
}

/// Publish the verified tree and its chosen remaps in a single rename.
pub fn stage_pending_restore(
    archive: &Path,
    password: &str,
    pending: &Path,
    options: &RestoreOptions,
) -> Result<(), BackupError> {
    let staged = unpack_verified(archive, password, parent_dir(pending), None)?;
    effective_roots(staged.manifest(), options)?;
    staged.publish(pending, options)?;
    Ok(())
}

pub fn write_pending_options(dir: &Path, options: &RestoreOptions) -> Result<(), BackupError> {
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(file.as_file(), options)
        .map_err(|e| BackupError::Other(format!("write restore options: {e}")))?;
    file.persist(dir.join(PENDING_OPTIONS_FILE))
        .map_err(|e| e.error)?;
    Ok(())
}

pub fn read_pending_options(dir: &Path) -> Option<RestoreOptions> {
    let path = regular_staged_file(dir, PENDING_OPTIONS_FILE).ok()?;
    serde_json::from_reader(std::fs::File::open(path).ok()?).ok()
}

pub(crate) fn effective_roots(
    manifest: &BackupManifest,
    options: &RestoreOptions,
) -> Result<Vec<BackupMediaRoot>, BackupError> {
    let mut roots = manifest.media_roots.clone();
    let mut labels = HashSet::new();
    for key in options.root_map.keys().chain(options.label_map.keys()) {
        if !roots.iter().any(|r| &r.label == key) {
            return Err(BackupError::Other(format!("unknown media root: {key}")));
        }
    }
    for root in &mut roots {
        if let Some(path) = options.root_map.get(&root.label) {
            if path.trim().is_empty() {
                return Err(BackupError::Other("a media path is empty".into()));
            }
            root.path = normalize_root_path(path);
        }
        if let Some(label) = options.label_map.get(&root.label) {
            if label.trim().is_empty()
                || label.contains(['/', '\\'])
                || matches!(label.as_str(), "." | "..")
            {
                return Err(BackupError::Other("invalid media root label".into()));
            }
            root.label = label.clone();
        }
        if !options.label_map.is_empty() && !labels.insert(root.label.to_lowercase()) {
            return Err(BackupError::Other(format!(
                "duplicate media root label: {}",
                root.label
            )));
        }
    }
    Ok(roots)
}

/// Prepare and verify the replacement on the same volume, then move the
/// original directory intact to its rollback location before installing it.
pub async fn apply_staged_restore(
    staged: &StagedRestore,
    data_dir: &Path,
    options: &RestoreOptions,
    progress: Option<&ProgressCallback>,
) -> Result<(BackupManifest, Vec<BackupMediaRoot>), BackupError> {
    let parent = parent_dir(data_dir);
    std::fs::create_dir_all(parent)?;
    let ready = private_tempdir(parent, "swarm-takeover-")?;
    let roots = prepare_replacement(staged, ready.path(), options, &[], false, progress).await?;
    let previous = data_dir.try_exists()?;
    let rollback = rollback_path(data_dir)?;
    install_replacement(ready.path(), data_dir, &rollback)?;
    if previous && options.skip_safety_copy {
        std::fs::remove_dir_all(rollback)?;
    }
    Ok((staged.manifest().clone(), roots))
}

/// Build the complete replacement data directory in `ready` from a verified
/// staging tree: rewrite media folder paths, write credentials owner-only.
/// Nothing outside `ready` (and, with `consume`, the staging tree) changes.
///
/// `consume` moves the staged files instead of copying them, for a staging
/// tree on the same volume that is thrown away afterwards. `moved_dirs` are
/// `(old, new)` locations of directories outside the media roots whose stored
/// paths need rewriting too.
pub(crate) async fn prepare_replacement(
    staged: &StagedRestore,
    ready: &Path,
    options: &RestoreOptions,
    moved_dirs: &[(String, String)],
    consume: bool,
    progress: Option<&ProgressCallback>,
) -> Result<Vec<BackupMediaRoot>, BackupError> {
    let manifest = staged.manifest();
    let roots = effective_roots(manifest, options)?;
    let mut secrets = BackupSecrets::default();
    for (i, (name, expected)) in manifest.files.iter().enumerate() {
        let src = regular_staged_file(staged.path(), name)?;
        let dest = ready.join(name);
        std::fs::create_dir_all(parent_dir(&dest))?;
        if consume {
            std::fs::rename(src, &dest)?;
        } else {
            std::fs::copy(src, &dest)?;
        }
        restrict_owner_only(&dest)?;
        if sha256_file(&dest)? != *expected {
            return Err(BackupError::Auth);
        }
        if name == "secrets.json" {
            secrets = serde_json::from_reader(std::fs::File::open(&dest)?)
                .map_err(|e| BackupError::Archive(format!("invalid credentials record: {e}")))?;
            std::fs::remove_file(dest)?;
        }
        if let Some(cb) = progress {
            cb((i + 1) as u64, manifest.files.len() as u64, name);
        }
    }
    if manifest.identity_fingerprint != read_fingerprint(ready) {
        return Err(BackupError::Archive(
            "identity fingerprint differs from manifest".into(),
        ));
    }
    if !options.root_map.is_empty() || !options.label_map.is_empty() {
        let path = ready.join("settings.json");
        let mut settings: serde_json::Value = serde_json::from_str(&swarm_core::text::decode(&std::fs::read(&path)?))
            .map_err(|e| BackupError::Archive(format!("invalid settings: {e}")))?;
        let entries = settings["media_roots"]
            .as_array_mut()
            .ok_or_else(|| BackupError::Archive("media roots missing from settings".into()))?;
        for entry in entries {
            let old = entry["label"].as_str().unwrap_or_default();
            let Some((_, root)) = manifest
                .media_roots
                .iter()
                .zip(&roots)
                .find(|(r, _)| r.label == old)
            else {
                return Err(BackupError::Archive(
                    "media roots differ from manifest".into(),
                ));
            };
            if entry["path"].as_str() != Some(root.path.as_str()) {
                // The saved SMB URL belongs to the source mount. Let the
                // desktop app discover a connection for the replacement path.
                if let Some(entry) = entry.as_object_mut() {
                    entry.remove("reconnect_url");
                }
            }
            entry["path"] = root.path.as_str().into();
            entry["label"] = root.label.as_str().into();
        }
        serde_json::to_writer_pretty(std::fs::File::create(&path)?, &settings)
            .map_err(|e| BackupError::Other(format!("write settings: {e}")))?;
    }
    let unlabeled = |path: &String| BackupMediaRoot {
        label: String::new(),
        path: path.clone(),
        asset_type: String::new(),
    };
    let (mut original, mut effective) = (manifest.media_roots.clone(), roots.clone());
    original.extend(moved_dirs.iter().map(|(old, _)| unlabeled(old)));
    effective.extend(moved_dirs.iter().map(|(_, new)| unlabeled(new)));
    remap::database_paths(&ready.join("library.sqlite"), &original, &effective).await?;

    // Finish all fallible preparation before moving the original installation.
    write_secrets(
        ready,
        &manifest.identity_fingerprint,
        &secrets,
        options.file_only_secrets,
    )?;
    Ok(roots)
}

/// A fresh sibling of `data_dir` to keep the current installation in.
pub(crate) fn rollback_path(data_dir: &Path) -> Result<PathBuf, BackupError> {
    let basename = data_dir
        .file_name()
        .ok_or_else(|| BackupError::Other("invalid data directory".into()))?;
    let mut rollback_name = basename.to_os_string();
    rollback_name.push(format!(".pre-restore-{:032x}", rand::random::<u128>()));
    Ok(parent_dir(data_dir).join(rollback_name))
}

/// Swap `ready` in as the data directory, keeping whatever was there intact
/// at `rollback`. Puts the original back if the swap cannot be finished.
pub(crate) fn install_replacement(
    ready: &Path,
    data_dir: &Path,
    rollback: &Path,
) -> Result<(), BackupError> {
    let previous = data_dir.try_exists()?;
    if previous {
        std::fs::rename(data_dir, rollback)?;
    }
    if let Err(err) = std::fs::rename(ready, data_dir) {
        if previous {
            std::fs::rename(rollback, data_dir).map_err(|undo| {
                BackupError::Other(format!(
                    "install failed ({err}); your original data is at {} ({undo})",
                    rollback.display()
                ))
            })?;
        }
        return Err(err.into());
    }
    Ok(())
}

/// Media-root health check after import: which roots are reachable.
pub fn check_roots_health(roots: &[BackupMediaRoot]) -> Vec<(String, String, bool)> {
    roots
        .iter()
        .map(|root| {
            let reachable = std::fs::read_dir(&root.path).is_ok();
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

pub const RETIRING_NOTICE: &str = "Retiring this server.";
pub const RETIRED_NOTICE: &str = "This server is retired. Import a backup to start serving again.";

pub fn mark_retired(data_dir: &Path, notice: &str) -> Result<(), BackupError> {
    std::fs::create_dir_all(data_dir)?;
    let mut marker = tempfile::NamedTempFile::new_in(data_dir)?;
    marker.write_all(notice.as_bytes())?;
    marker.as_file().sync_all()?;
    marker
        .persist(retired_marker(data_dir))
        .map_err(|e| e.error)?;
    Ok(())
}

/// Clear the local credentials, including copies left by older installs.
/// The marker blocks startup even when the OS denies credential cleanup.
pub fn retire_server(data_dir: &Path, fingerprint: &str) -> Result<(), BackupError> {
    mark_retired(data_dir, RETIRING_NOTICE)?;
    let mut failures = Vec::new();
    for (service, fallback) in [
        ("swarm-server", "stun-token"),
        ("swarm-server-managed-owner", "managed-swarm-claim"),
    ] {
        let result =
            backup_store(service, fingerprint, data_dir.join(fallback), false).and_then(|store| {
                store
                    .delete()
                    .map_err(|e| BackupError::Other(e.to_string()))
            });
        if let Err(err) = result {
            failures.push(format!("{service}: {err}"));
        }
    }
    if let Err(error) =
        swarm_stun_client::TokenStore::file_only(data_dir.join(crate::platform::LINK_FILE)).delete()
    {
        failures.push(format!("platform registration: {error}"));
    }
    if !failures.is_empty() {
        return Err(BackupError::Other(failures.join(", ")));
    }
    mark_retired(data_dir, RETIRED_NOTICE)
}

/// Finish after all sockets, link supervisors and scan tasks in the old
/// process have stopped. Only local membership is cleared so the archive's
/// copy of the credentials remains valid at the rendezvous service.
pub async fn retire_server_offline(dir: &Path) -> Result<(), BackupError> {
    let clear_link = async {
        if dir.join("server-state.sqlite").try_exists()? {
            let state = crate::state_db::StateDb::open(dir).await?;
            state.clear_stun_link().await?;
            state.clear_managed_swarm_identity().await?;
            state.replace_swarm_dependents(&[]).await?;
        }
        Ok::<_, BackupError>(())
    }
    .await;
    let cleanup = retire_server(dir, &read_fingerprint(dir));
    let failures: Vec<_> = [clear_link, cleanup]
        .into_iter()
        .filter_map(Result::err)
        .map(|e| e.to_string())
        .collect();
    if failures.is_empty() {
        return Ok(());
    }
    let notice = format!(
        "Serving is disabled. Retry retirement to finish cleanup. {}",
        failures.join(", ")
    );
    mark_retired(dir, &notice)?;
    Err(BackupError::Other(notice))
}

/// The OS owns this lock until the process exits, including during startup
/// and while the live data directory is being replaced. Keep the older PID
/// check as well so a CLI restore still recognizes earlier desktop builds.
pub fn lock_install(data_dir: &Path) -> std::io::Result<std::fs::File> {
    let mut name = data_dir
        .file_name()
        .ok_or_else(|| std::io::Error::other("invalid data directory"))?
        .to_os_string();
    name.push(".run-lock");
    let parent = parent_dir(data_dir);
    std::fs::create_dir_all(parent)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(name))?;
    file.try_lock()?;
    Ok(file)
}

/// Advisory run marker: the GUI writes its pid here once the core is up so
/// the headless `swarm-backup restore` can refuse while the server owns the
/// data dir. Stale after a crash — the CLI treats a dead pid (or a pid that
/// no longer looks like this app) as absent.
pub fn write_server_lock(data_dir: &Path) {
    let _ = std::fs::write(data_dir.join("server.lock"), std::process::id().to_string());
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
    system.refresh_processes(
        sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]),
        true,
    );
    let Some(process_) = system.process(sysinfo::Pid::from_u32(pid)) else {
        return false;
    };
    let name = process_.name().to_string_lossy().to_lowercase();
    name.contains("swarm")
}

#[cfg(test)]
#[path = "backup/takeover_tests.rs"]
mod takeover_tests;

//! Scenario category: Backup & Restore round trips (issue #566).
//!
//! Exercises the real `backup_create` / `backup_inspect` / `backup_restore` /
//! `backup_retire` command handlers plus `swarm_server::backup`'s round trip
//! directly: a fixture data dir (identity, settings, both SQLite databases,
//! secrets, CA, artwork) is backed up while its library database is held
//! open (the way a running core holds it), then restored onto a "new
//! machine" with a remapped root. No core is started, so the inline restore
//! path applies — same bytes, same module, as the staged production path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::harness::test_app;
use crate::{backup_create, backup_inspect, backup_restore, backup_retire, AppState};
use tauri::Manager;

const PASSWORD: &str = "correct-horse-9";
const OLD_ROOT: &str = "/mnt/old-machine/media";
// Restoring writes paths the way this system does.
const NEW_ROOT: &str = if cfg!(windows) { r"D:\new-machine\media" } else { "/Volumes/new-machine/media" };

// Keep the OS boundary in memory for these synthetic installs. The app
// still reads and writes its real per-install fallback files.
fn isolated_keyring() {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
}

/// A realistic source install: identity + settings + both databases +
/// secrets + CA + artwork, mirroring what the issue lists as "in backup".
async fn fixture_source_dir(tag: &str) -> (tempfile::TempDir, PathBuf) {
    isolated_keyring();
    let tmp = tempfile::tempdir().expect("temp source dir");
    let dir = tmp.path().join(tag);
    std::fs::create_dir_all(&dir).unwrap();

    // QUIC identity the TVs pin (fingerprint must survive the round trip).
    swarm_p2p::identity::ensure_identity(&dir).expect("ensure identity");

    // Settings with one media root (label + path + asset type).
    let settings = serde_json::json!({
        "media_roots": [
            {"label": "Movies", "path": OLD_ROOT, "asset_type": "movies"}
        ],
        "tmdb_api_key": "tmdb-secret",
        "mcp_access_token": "swarm_mcp_test",
    });
    std::fs::write(
        dir.join("settings.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();

    // library.sqlite with a liked entry and an absolute Whisper sidecar path.
    let library_options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.join("library.sqlite"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(library_options)
        .await
        .expect("open fixture library");
    sqlx::query(
        "CREATE TABLE library_entries (entry_key TEXT PRIMARY KEY, relative_path TEXT NOT NULL UNIQUE)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE TABLE subtitle_tracks (entry_key TEXT NOT NULL, id TEXT NOT NULL, language TEXT NOT NULL, label TEXT NOT NULL, source TEXT NOT NULL, format TEXT NOT NULL, file_path TEXT NOT NULL, fingerprint TEXT NOT NULL, generated_at_ms INTEGER NOT NULL, PRIMARY KEY (entry_key, id))")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE scan_manifest (scan_id TEXT, relative_path TEXT, absolute_path TEXT, relative_under_path TEXT, size INTEGER, modified_time INTEGER)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE deleted_library_entries (entry_key TEXT, relative_path TEXT)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO library_entries (entry_key, relative_path) VALUES ('m1', 'Movies/film.mkv')")
        .execute(&pool)
        .await
        .unwrap();
    let sidecar = format!("{OLD_ROOT}/film.en.vtt");
    sqlx::query("INSERT INTO subtitle_tracks (entry_key, id, language, label, source, format, file_path, fingerprint, generated_at_ms) VALUES ('m1', 'whisper-en', 'en', 'English', 'whisper', 'vtt', ?, 'fp', 1)")
        .bind(&sidecar)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO scan_manifest (scan_id, relative_path, absolute_path, relative_under_path, size, modified_time) VALUES ('s', 'Movies/film.mkv', ?, 'film.mkv', 10, 1)")
        .bind(format!("{OLD_ROOT}/film.mkv"))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    // server-state.sqlite (paired devices / swarm rows live here).
    let state_options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.join("server-state.sqlite"))
        .create_if_missing(true);
    let state_pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(state_options)
        .await
        .expect("open fixture state db");
    sqlx::query("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL)")
        .execute(&state_pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO kv (k, v) VALUES ('swarm-link', 'linked')")
        .execute(&state_pool)
        .await
        .unwrap();
    state_pool.close().await;

    std::fs::write(dir.join("machine-id"), "machine-abc").unwrap();
    std::fs::write(dir.join("stun-token"), "stun-secret").unwrap();
    std::fs::write(dir.join("managed-swarm-claim"), "claim-secret").unwrap();
    std::fs::create_dir_all(dir.join("http_ca")).unwrap();
    std::fs::write(dir.join("http_ca").join("ca-cert.pem"), "CERT").unwrap();
    std::fs::write(dir.join("http_ca").join("ca-key.pem"), "KEY").unwrap();
    std::fs::create_dir_all(dir.join("artwork-cache")).unwrap();
    std::fs::write(dir.join("artwork-cache").join("a.jpg"), b"fake-jpeg").unwrap();
    (tmp, dir)
}

async fn read_fixture_subtitle_path(dir: &Path) -> String {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", dir.join("library.sqlite").display()))
        .await
        .unwrap();
    let path: String =
        sqlx::query_scalar("SELECT file_path FROM subtitle_tracks WHERE entry_key='m1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    pool.close().await;
    path
}

fn fingerprint_of(dir: &Path) -> String {
    swarm_server::backup::inspect_fingerprint(dir)
}

#[tokio::test]
async fn backup_rejects_a_short_password_before_touching_disk() {
    let test_app = test_app();
    let app = test_app.handle();
    let out_tmp = tempfile::tempdir().expect("temp out dir");
    let out = out_tmp.path().join("should-not-exist.swarmbak");
    let err = backup_create(app.clone(), out.to_string_lossy().to_string(), "short".to_string())
        .await
        .expect_err("short password must be rejected");
    assert!(err.contains("8 characters"), "unexpected error: {err}");
    assert!(!out.exists(), "rejected backup must not write a file");
}

#[tokio::test]
async fn backup_create_and_inspect_roundtrip_through_the_commands() {
    let (_tmp, src) = fixture_source_dir("src").await;
    let archive = _tmp.path().join("take.swarmbak");
    // Back up via the module (same bytes the command writes), then inspect
    // via the command the UI calls.
    let manifest = swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");
    assert_eq!(manifest.media_roots.len(), 1);
    assert_eq!(manifest.media_roots[0].label, "Movies");
    assert_eq!(manifest.media_roots[0].path, OLD_ROOT);
    assert!(!manifest.identity_fingerprint.is_empty());

    let inspected = backup_inspect(archive.to_string_lossy().to_string(), PASSWORD.to_string())
        .await
        .expect("inspect with the right password");
    assert_eq!(inspected.identity_fingerprint, manifest.identity_fingerprint);
    assert_eq!(inspected.files, manifest.files);

    backup_inspect(archive.to_string_lossy().to_string(), "wrong-password".to_string())
        .await
        .expect_err("wrong password must fail");
}

#[tokio::test]
async fn restore_takes_over_as_the_same_server_with_a_remapped_root() {
    let (_src_tmp, src) = fixture_source_dir("src").await;
    let archive = _src_tmp.path().join("take.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");
    let source_fingerprint = fingerprint_of(&src);

    // "New machine": an empty data dir + the media at its new path.
    let dst_tmp = tempfile::tempdir().expect("temp dst");
    let dst = dst_tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();

    let mut root_map = HashMap::new();
    root_map.insert("Movies".to_string(), NEW_ROOT.to_string());
    let options = swarm_server::backup::RestoreOptions {
        root_map,
        label_map: HashMap::new(),
        file_only_secrets: true,
        skip_safety_copy: true,
    };
    let (manifest, roots) =
        swarm_server::backup::restore_backup(&archive, PASSWORD, &dst, &options, None)
            .await
            .expect("restore_backup");

    // Same identity: paired TVs/Roku keep working with no re-pairing.
    assert_eq!(manifest.identity_fingerprint, source_fingerprint);
    assert_eq!(fingerprint_of(&dst), source_fingerprint);
    // Settings + manifest roots point at the new path.
    assert_eq!(roots[0].path, NEW_ROOT);
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dst.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(settings["media_roots"][0]["path"], NEW_ROOT);
    assert_eq!(settings["tmdb_api_key"], "tmdb-secret");
    // Whisper sidecar + scan manifest follow the remap.
    assert_eq!(
        read_fixture_subtitle_path(&dst).await,
        Path::new(NEW_ROOT).join("film.en.vtt").to_string_lossy()
    );
    // STUN + managed-swarm secrets migrated to this machine's store.
    assert_eq!(
        std::fs::read_to_string(dst.join("stun-token")).unwrap(),
        "stun-secret"
    );
    assert_eq!(
        std::fs::read_to_string(dst.join("managed-swarm-claim")).unwrap(),
        "claim-secret"
    );
    // Library rows, state rows, CA and artwork all carried over.
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", dst.join("library.sqlite").display()))
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM library_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    pool.close().await;
    assert!(dst.join("http_ca").join("ca-cert.pem").is_file());
    assert!(dst.join("artwork-cache").join("a.jpg").is_file());
    // Health check flags the (nonexistent-in-test) new root as unreachable —
    // on a real machine this is the permissions/mount report.
    let health = swarm_server::backup::check_roots_health(&roots);
    assert_eq!(health.len(), 1);
}

#[tokio::test]
async fn backup_restore_command_applies_inline_when_no_core_is_running() {
    // Same production command the UI calls — with no core started in this
    // process it restores directly (no restart needed).
    let (_src_tmp, src) = fixture_source_dir("src").await;
    let archive = _src_tmp.path().join("take.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");
    let source_fingerprint = fingerprint_of(&src);

    let test_app = test_app();
    let app = test_app.handle();
    let mut root_map = HashMap::new();
    root_map.insert("Movies".to_string(), NEW_ROOT.to_string());
    let result = backup_restore(
        app.clone(),
        app.state(),
        archive.to_string_lossy().to_string(),
        PASSWORD.to_string(),
        root_map,
        HashMap::new(),
    )
    .await
    .expect("command restore with no core running");
    assert!(!result.restarted);
    assert_eq!(result.manifest.identity_fingerprint, source_fingerprint);
    assert_eq!(result.roots[0].path, NEW_ROOT);
    let dir = crate::app_data_dir(&app).expect("test data dir");
    assert_eq!(fingerprint_of(&dir), source_fingerprint);
    assert_eq!(read_fixture_subtitle_path(&dir).await, Path::new(NEW_ROOT).join("film.en.vtt").to_string_lossy());
}

#[tokio::test]
async fn restore_with_a_wrong_password_or_tampered_archive_changes_nothing() {
    let (_src_tmp, src) = fixture_source_dir("src").await;
    let archive = _src_tmp.path().join("take.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");

    let dst_tmp = tempfile::tempdir().expect("temp dst");
    let dst = dst_tmp.path().join("dst");
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(dst.join("keep.txt"), "untouched").unwrap();

    let options = swarm_server::backup::RestoreOptions {
        file_only_secrets: true,
        skip_safety_copy: true,
        ..Default::default()
    };
    swarm_server::backup::restore_backup(&archive, "wrong-password", &dst, &options, None)
        .await
        .expect_err("wrong password must fail");
    assert_eq!(
        std::fs::read_to_string(dst.join("keep.txt")).unwrap(),
        "untouched"
    );
    assert!(!dst.join("settings.json").exists());

    // Flip a byte in the ciphertext tail: authentication must fail.
    let mut bytes = std::fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    let tampered = _src_tmp.path().join("tampered.swarmbak");
    std::fs::write(&tampered, &bytes).unwrap();
    swarm_server::backup::restore_backup(&tampered, PASSWORD, &dst, &options, None)
        .await
        .expect_err("tampered archive must fail");
    assert_eq!(
        std::fs::read_to_string(dst.join("keep.txt")).unwrap(),
        "untouched"
    );
    assert!(!dst.join("settings.json").exists());
}

#[tokio::test]
async fn restore_over_an_existing_install_keeps_a_rollback_safety_copy() {
    let (_src_tmp, src) = fixture_source_dir("src").await;
    let archive = _src_tmp.path().join("take.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");

    // Existing install with its own identity + settings.
    let dst_tmp = tempfile::tempdir().expect("temp dst");
    std::fs::write(dst_tmp.path().join("settings.json"), r#"{"media_roots":[]}"#).unwrap();
    std::fs::write(dst_tmp.path().join("precious.txt"), "rollback-me").unwrap();

    let options = swarm_server::backup::RestoreOptions {
        file_only_secrets: true,
        skip_safety_copy: false,
        ..Default::default()
    };
    swarm_server::backup::restore_backup(&archive, PASSWORD, dst_tmp.path(), &options, None)
        .await
        .expect("restore over existing install");

    // A sibling rollback copy holds the pre-restore state.
    let base = dst_tmp.path().file_name().unwrap().to_string_lossy().to_string();
    let mut found = false;
    for entry in std::fs::read_dir(dst_tmp.path().parent().unwrap()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&format!("{base}.pre-restore-")) {
            let kept = std::fs::read_to_string(entry.path().join("precious.txt"));
            assert_eq!(kept.unwrap(), "rollback-me");
            found = true;
        }
    }
    assert!(found, "expected a .pre-restore-* rollback copy next to the data dir");
    // And the restore itself landed.
    assert!(dst_tmp.path().join("library.sqlite").is_file());
}

#[tokio::test]
async fn restore_tolerates_a_library_database_without_media_tables() {
    isolated_keyring();
    // A bare/foreign SQLite file (or an archive from an install whose
    // library was never scanned) must not fail the restore: there is simply
    // nothing path-like to rewrite.
    let src_tmp = tempfile::tempdir().expect("temp src");
    let src = src_tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    swarm_p2p::identity::ensure_identity(&src).expect("ensure identity");
    std::fs::write(
        src.join("settings.json"),
        r#"{"media_roots":[{"label":"Movies","path":"/mnt/old/media","asset_type":"movies"}]}"#,
    )
    .unwrap();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(src.join("library.sqlite"))
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE unrelated (x INTEGER)")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let archive = src_tmp.path().join("bare.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("create_backup");
    let dst_tmp = tempfile::tempdir().expect("temp dst");
    let mut root_map = HashMap::new();
    root_map.insert("Movies".to_string(), NEW_ROOT.to_string());
    let options = swarm_server::backup::RestoreOptions {
        root_map,
        file_only_secrets: true,
        skip_safety_copy: true,
        ..Default::default()
    };
    let (_, roots) =
        swarm_server::backup::restore_backup(&archive, PASSWORD, dst_tmp.path(), &options, None)
            .await
            .expect("restore with a table-less library must succeed");
    assert_eq!(roots[0].path, NEW_ROOT);
}

#[tokio::test]
async fn backup_snapshot_is_consistent_while_the_database_is_open() {
    let (_tmp, src) = fixture_source_dir("src").await;
    // Hold the library the way a running core does while backing up.
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(2)
        .connect(&format!("sqlite://{}", src.join("library.sqlite").display()))
        .await
        .unwrap();
    let archive = _tmp.path().join("busy.swarmbak");
    swarm_server::backup::create_backup(&src, &archive, PASSWORD, None)
        .await
        .expect("backup with the database held open");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM library_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    pool.close().await;

    let dst_tmp = tempfile::tempdir().expect("temp dst");
    let options = swarm_server::backup::RestoreOptions {
        file_only_secrets: true,
        skip_safety_copy: true,
        ..Default::default()
    };
    swarm_server::backup::restore_backup(&archive, PASSWORD, dst_tmp.path(), &options, None)
        .await
        .expect("restore of a busy-time backup");
    assert_eq!(read_fixture_subtitle_path(dst_tmp.path()).await, format!("{OLD_ROOT}/film.en.vtt"));
}

#[tokio::test]
async fn retire_blocks_the_core_until_an_import_takes_over() {
    isolated_keyring();
    let test_app = test_app();
    let app = test_app.handle();
    // Seed the isolated data dir with an identity so retire has secrets.
    let dir = crate::app_data_dir(&app).expect("test data dir");
    swarm_p2p::identity::ensure_identity(&dir).expect("ensure identity");
    std::fs::write(dir.join("stun-token"), "stun-secret").unwrap();

    backup_retire(app.clone(), app.state())
        .await
        .expect("retire should succeed");
    assert!(
        swarm_server::backup::retired_marker(&dir).exists(),
        "retire must leave a marker"
    );
    assert!(
        !dir.join("stun-token").exists(),
        "retire must delete the stored secret"
    );
    let result = app.state::<AppState>().core(&app).await;
    match result {
        Err(err) => assert!(err.contains("retired"), "unexpected error: {err}"),
        Ok(_) => panic!("retired server must refuse to start a core"),
    }
}

#[tokio::test]
async fn failed_pending_import_preserves_the_old_install_and_accepts_a_retry() {
    let (tmp, src) = fixture_source_dir("src").await;
    let archive = tmp.path().join("transfer.swarmbak");
    let dst = tmp.path().join("dst");
    std::fs::create_dir(&dst).unwrap();
    let previous = swarm_p2p::identity::ensure_identity(&dst).unwrap().fingerprint;
    let manifest = swarm_server::backup::create_backup(&src, &archive, PASSWORD, None).await.unwrap();
    let pending = swarm_server::backup::pending_dir(&dst);
    let options = swarm_server::backup::RestoreOptions {
        file_only_secrets: true, ..Default::default()
    };
    // Also cover leftovers from older builds that died before writing a manifest.
    std::fs::create_dir(&pending).unwrap();
    assert!(!crate::finish_pending_restore(dst.clone()).await.unwrap().1);
    assert!(!pending.exists());
    swarm_server::backup::stage_pending_restore(&archive, PASSWORD, &pending, &options).unwrap();
    std::fs::write(pending.join("artwork-cache/a.jpg"), b"incomplete").unwrap();
    assert!(!crate::finish_pending_restore(dst.clone()).await.unwrap().1);
    assert!(!pending.exists());
    assert_eq!(fingerprint_of(&dst), previous);
    swarm_server::backup::stage_pending_restore(&archive, PASSWORD, &pending, &options).unwrap();
    assert!(crate::finish_pending_restore(dst.clone()).await.unwrap().1);
    assert_eq!(fingerprint_of(&dst), manifest.identity_fingerprint);
}

#[tokio::test]
async fn backup_command_reports_large_files_and_keeps_media_out_of_the_archive() {
    isolated_keyring();
    let test_app = test_app();
    let app = test_app.handle();
    let src = crate::app_data_dir(&app).unwrap();
    for tree in ["models", "artwork-cache", "logs", "transcodes", "media"] {
        std::fs::create_dir(src.join(tree)).unwrap();
    }
    let settings = serde_json::json!({"media_roots":[{"label":"Local","path":src.join("media"),"asset_type":"movies"}]});
    std::fs::write(src.join("settings.json"), settings.to_string()).unwrap();
    std::fs::write(src.join("models/local.bin"), vec![42; 9 * 1024 * 1024]).unwrap();
    for file in ["artwork-cache/poster.jpg", "logs/server.log", "transcodes/output.mp4",
        "media/Film.mp4", "library.sqlite.pre-v1-backup", "stun-link.json"] {
        std::fs::write(src.join(file), b"fixture").unwrap();
    }
    let updates = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = updates.clone();
    use tauri::Listener;
    app.listen("backup-progress", move |event| {
        let value: (u64,u64,String) = serde_json::from_str(event.payload()).unwrap();
        seen.lock().unwrap().push(value);
    });
    let out = tempfile::tempdir().unwrap();
    let archive = out.path().join("transfer.swarmbak");
    let manifest = backup_create(app.clone(), archive.to_str().unwrap().into(), PASSWORD.into()).await.unwrap();
    let names: Vec<_> = manifest.files.iter().map(|(name,_)| name.as_str()).collect();
    assert!(names.contains(&"models/local.bin") && names.contains(&"artwork-cache/poster.jpg"));
    assert_eq!(names.len(), 4); // settings, both cache files, credential record
    assert!(updates.lock().unwrap().iter().filter(|(done,total,name)| name=="models/local.bin" && done<total).count() >= 2);
    assert_eq!(manifest.format_version, 1);
    assert_eq!(manifest.server_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest.source_os, std::env::consts::OS);
    assert!(manifest.created_at_ms > 0);
    assert_eq!(manifest.media_roots[0].asset_type, "movies");
    assert!(manifest.files.iter().all(|(_, hash)| hash.len() == 64));
    assert!(swarm_server::backup::inspect_backup(&archive, "").is_err());
    assert!(!swarm_server::backup::retired_marker(&src).exists());
}

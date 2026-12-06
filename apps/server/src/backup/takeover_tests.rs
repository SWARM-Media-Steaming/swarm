use super::*;
use crate::state_db::StateDb;
use std::sync::Arc;
use swarm_core::entry_key::entry_key;
use swarm_media::roots::{MediaRoot, MediaRootAssetType};
use swarm_media::scan::scan_roots;
use swarm_media::serve::{Body, MediaService};
use swarm_media::store::{Library, SubtitleRecord};

/// Exercise the actual scanner's keys and foreign keys, including a label swap
/// where both roots contain a file of the same name.
#[tokio::test]
async fn rescan_after_takeover_keeps_history_jobs_and_subtitle_playback() {
    keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("source");
    let dst = tmp.path().join("destination");
    let archive = tmp.path().join("transfer.swarmbak");
    std::fs::create_dir(&src).unwrap();
    let identity = swarm_p2p::identity::ensure_identity(&src).unwrap();
    let state = StateDb::open(&src).await.unwrap();
    state
        .save_local_peer("fixture-tv", "Living room")
        .await
        .unwrap();
    state
        .save_http_media_device("fixture-roku-hash", "Bedroom")
        .await
        .unwrap();
    drop(state);
    let mut roots = Vec::new();
    for (label, dir) in [("Mø_%", "a"), ("Shows", "b")] {
        let path = tmp.path().join(dir);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("Film.mp4"), label.as_bytes()).unwrap();
        roots.push(MediaRoot {
            label: label.into(),
            path,
            asset_type: MediaRootAssetType::Movies,
        });
    }
    let mut settings = serde_json::json!({
        "media_roots": roots.iter().map(|r| serde_json::json!({"label":r.label, "path":r.path, "asset_type":"movies"})).collect::<Vec<_>>(),
        "local_transcription_enabled": true, "example_setting": 42
    });
    settings["media_roots"][0]["reconnect_url"] = "smb://old-nas/media".into();
    settings["media_roots"][1]["reconnect_url"] = "smb://old-nas/shows".into();
    std::fs::write(src.join("settings.json"), settings.to_string()).unwrap();
    let db_path = src.join("library.sqlite");
    let library = Arc::new(Library::open(db_path.to_str().unwrap()).await.unwrap());
    scan_roots(&library, &roots, None).await.unwrap();
    let old = entry_key("Mø_%/Film.mp4");
    let new = entry_key("Shows/Film.mp4");
    let record = library.get(&old).await.unwrap().unwrap();
    library
        .set_like(&old, "viewer", "Viewer", true)
        .await
        .unwrap();
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO buzz_sessions VALUES ('s','viewer',NULL,'discovery','{}',1,1)")
        .execute(&pool)
        .await
        .unwrap();
    let picks = serde_json::json!([{"media_id":old, "title":"Film"}]).to_string();
    library
        .record_buzz_event(
            "s",
            "play",
            None,
            None,
            Some(&picks),
            Some(&old),
            None,
            None,
        )
        .await
        .unwrap();
    sqlx::query("INSERT INTO transcription_jobs VALUES (?, ?, 'local', 'en', 'transcribing', 2, 0, NULL, 1, 1)")
        .bind(&old).bind(&record.fingerprint).execute(&pool).await.unwrap();
    library
        .store_transcription_segment(&old, 0, "[1]")
        .await
        .unwrap();
    sqlx::query("INSERT INTO credits_detection_jobs VALUES (?, ?, 1, 'analyzing', NULL, 1, 1)")
        .bind(&old)
        .bind(&record.fingerprint)
        .execute(&pool)
        .await
        .unwrap();
    library
        .store_credits_checkpoint(&old, &record.fingerprint, 10, 20, "[]", "[]", None)
        .await
        .unwrap();
    let subtitle = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nA line of dialogue.\n";
    let sidecar = roots[0].path.join("Film.en.vtt");
    std::fs::write(&sidecar, subtitle).unwrap();
    library
        .upsert_subtitle(&SubtitleRecord {
            id: "whisper-en".into(),
            entry_key: old.clone(),
            language: "en".into(),
            label: "English".into(),
            source: "whisper".into(),
            format: "vtt".into(),
            file_path: sidecar.to_str().unwrap().into(),
            fingerprint: record.fingerprint.clone(),
        })
        .await
        .unwrap();

    // A live transcription transaction holds the writer lock. A real rescan
    // starts while the snapshot is taken, and can finish when the lock is released.
    let mut writing = pool.begin().await.unwrap();
    sqlx::query("UPDATE transcription_jobs SET completed_segments=2 WHERE entry_key=?")
        .bind(&old)
        .execute(&mut *writing)
        .await
        .unwrap();
    let scanner = Arc::clone(&library);
    let scan_roots_a = roots.clone();
    let (started, scanning) = tokio::sync::oneshot::channel();
    let scan = tokio::spawn(async move {
        started.send(()).unwrap();
        scan_roots(&scanner, &scan_roots_a, None).await
    });
    scanning.await.unwrap();
    let password = format!("{:032x}", rand::random::<u128>());
    let manifest = create_backup_with_store(&src, &archive, &password, None, true)
        .await
        .unwrap();
    assert!(!scan.is_finished());
    writing.rollback().await.unwrap();
    scan.await.unwrap().unwrap();
    assert!(manifest
        .files
        .iter()
        .all(|(name, _)| !name.ends_with(".mp4") && !name.ends_with(".vtt")));
    assert_eq!(manifest.identity_fingerprint, identity.fingerprint);
    assert!(!retired_marker(&src).exists());
    pool.close().await;
    drop(library);
    retire_server_offline(&src).await.unwrap();
    assert!(retired_marker(&src).is_file());

    let share = tmp.path().join("remounted");
    std::fs::rename(&roots[0].path, &share).unwrap();
    let options = RestoreOptions {
        label_map: HashMap::from([
            ("Mø_%".into(), "Shows".into()),
            ("Shows".into(), "Mø_%".into()),
        ]),
        root_map: HashMap::from([("Mø_%".into(), share.to_str().unwrap().into())]),
        file_only_secrets: true,
        ..Default::default()
    };
    restore_backup(&archive, &password, &dst, &options, None)
        .await
        .unwrap();
    let settings: serde_json::Value =
        serde_json::from_reader(std::fs::File::open(dst.join("settings.json")).unwrap()).unwrap();
    assert!(settings["media_roots"][0].get("reconnect_url").is_none());
    assert_eq!(settings["media_roots"][1]["reconnect_url"], "smb://old-nas/shows");
    assert_eq!(read_fingerprint(&dst), identity.fingerprint);
    assert!(!retired_marker(&dst).exists());
    let state = StateDb::open(&dst).await.unwrap();
    assert_eq!(
        state.local_peers().await.unwrap()[0].fingerprint,
        "fixture-tv"
    );
    assert_eq!(
        state
            .http_media_device_name("fixture-roku-hash")
            .await
            .unwrap()
            .as_deref(),
        Some("Bedroom")
    );
    roots[0].path = share.clone();
    roots[0].label = "Shows".into();
    roots[1].label = "Mø_%".into();
    let db_path = dst.join("library.sqlite");
    let restored = Arc::new(Library::open(db_path.to_str().unwrap()).await.unwrap());
    scan_roots(&restored, &roots, None).await.unwrap();
    assert_eq!(restored.list().await.unwrap().len(), 2);
    assert_eq!(
        restored.get(&new).await.unwrap().unwrap().fingerprint,
        record.fingerprint
    );
    let history = restored.buzz_history("viewer", None).await.unwrap();
    assert!(history.liked.contains(&new));
    assert_eq!(history.watched[&new].play_count, 1);
    let db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path),
    )
    .await
    .unwrap();
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT completed_segments,
        (SELECT count(*) FROM transcription_segments WHERE entry_key=j.entry_key),
        (SELECT count(*) FROM credits_detection_checkpoints WHERE entry_key=j.entry_key AND tail_start_ms=10)
        FROM transcription_jobs j JOIN credits_detection_jobs c USING(entry_key) WHERE j.entry_key=?")
        .bind(&new).fetch_one(&db).await.unwrap();
    assert_eq!(counts, (1, 1, 1));
    let recorded: String =
        sqlx::query_scalar("SELECT recommendations_json FROM buzz_events WHERE media_id=?")
            .bind(&new)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&recorded).unwrap()[0]["media_id"],
        new
    );
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_optional(&db)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("PRAGMA integrity_check")
            .fetch_one(&db)
            .await
            .unwrap(),
        "ok"
    );
    let service = MediaService::new(restored, share);
    let request = serde_json::from_value(
        serde_json::json!({"path":format!("/subtitles/{new}/whisper-en.vtt")}),
    )
    .unwrap();
    let response = service.resolve(&request).await;
    assert_eq!(response.header.status, 200);
    assert!(matches!(response.body, Body::Bytes(bytes) if bytes == subtitle.as_bytes()));
}

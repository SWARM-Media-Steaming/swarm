//! Translate stored paths and their derived catalog keys in the private restore database.
use super::{BackupError, BackupMediaRoot};
use sqlx::{Connection, SqliteConnection};
use std::collections::{HashMap, HashSet};
use std::path::Path;

type Column = (&'static str, &'static str);
type Changes = HashMap<String, String>;

const KEY_COLUMNS: &[Column] = &[
    ("library_entries", "entry_key"),
    ("library_entries", "parent_entry_key"),
    ("deleted_library_entries", "entry_key"),
    ("library_changes", "entry_key"),
    ("subtitle_tracks", "entry_key"),
    ("entry_likes", "entry_key"),
    ("buzz_events", "media_id"),
    ("client_errors", "entry_key"),
    ("track_lyrics", "entry_key"),
    ("transcription_jobs", "entry_key"),
    ("transcription_segments", "entry_key"),
    ("credits_detection_jobs", "entry_key"),
    ("credits_detection_checkpoints", "entry_key"),
    ("local_credits_markers", "entry_key"),
    ("artwork_refresh_queue", "entry_key"),
    ("artwork_refresh_history", "entry_key"),
];

const RELATIVE_COLUMNS: &[Column] = &[
    ("library_entries", "relative_path"),
    ("deleted_library_entries", "relative_path"),
    ("scan_manifest", "relative_path"),
    ("asset_metadata_history", "source_relative_path"),
    ("library_entries", "poster_relative_path"),
    ("library_entries", "season_poster_relative_path"),
    ("library_entries", "backdrop_relative_path"),
    ("library_entries", "cover_relative_path"),
    ("library_entries", "artist_art_relative_path"),
    ("asset_metadata_history", "poster_relative_path"),
    ("asset_metadata_history", "season_poster_relative_path"),
    ("asset_metadata_history", "backdrop_relative_path"),
    ("asset_metadata_history", "cover_relative_path"),
    ("asset_metadata_history", "artist_art_relative_path"),
];

const ABSOLUTE_COLUMNS: &[Column] = &[
    ("subtitle_tracks", "file_path"),
    ("scan_manifest", "absolute_path"),
];
const BUZZ_PICKS: Column = ("buzz_events", "recommendations_json");

fn renamed_path(path: &str, labels: &HashMap<&str, &str>) -> Option<String> {
    let (label, tail) = path.split_once(['/', '\\'])?;
    let new_label = labels.get(label)?;
    Some(format!("{new_label}/{}", tail.replace('\\', "/")))
}

fn moved_path(value: &str, roots: &[(String, &str, bool)]) -> Option<String> {
    let path = value.replace('\\', "/");
    for (old, new, case_insensitive) in roots {
        let Some(prefix) = path.get(..old.len()) else {
            continue;
        };
        let tail = &path[old.len()..];
        if !(prefix == old || *case_insensitive && prefix.eq_ignore_ascii_case(old))
            || (!tail.is_empty() && !tail.starts_with('/'))
        {
            continue;
        }
        let target = joined(new, tail.trim_start_matches('/'), std::path::MAIN_SEPARATOR);
        return (target != value).then_some(target);
    }
    None
}

/// `tail` (always `/`-separated here) under `root`, written the way this
/// machine's scan writes it, so a rescan recognizes the stored path.
fn joined(root: &str, tail: &str, separator: char) -> String {
    if tail.is_empty() {
        return root.to_owned();
    }
    let root = root.trim_end_matches(if separator == '\\' { &['/', '\\'][..] } else { &['/'] });
    let mut path = format!("{root}/{tail}");
    if separator == '\\' {
        path = path.replace('/', "\\");
    }
    path
}

async fn collect_changes(
    db: &mut SqliteConnection,
    columns: &[Column],
    translate: impl Fn(&str) -> Option<String>,
) -> Result<Changes, BackupError> {
    let mut changes = Changes::new();
    for (table, column) in columns {
        let values: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT DISTINCT {column} FROM {table} WHERE {column} IS NOT NULL"
        ))
        .fetch_all(&mut *db)
        .await?;
        for value in values {
            if let Some(updated) = translate(&value) {
                changes.insert(value, updated);
            }
        }
    }
    Ok(changes)
}

/// Both passes use the original mapping, including for A↔B swaps. Temporary
/// values keep PRIMARY KEY and UNIQUE constraints valid between updates.
async fn apply_changes(
    db: &mut SqliteConnection,
    columns: &[Column],
    changes: &Changes,
) -> Result<(), BackupError> {
    if changes.is_empty() {
        return Ok(());
    }
    sqlx::query("DELETE FROM temp.restore_changes")
        .execute(&mut *db)
        .await?;
    for chunk in changes.iter().collect::<Vec<_>>().chunks(300) {
        let mut insert = sqlx::QueryBuilder::new("INSERT INTO temp.restore_changes (old, new) ");
        insert.push_values(chunk, |mut row, (old, new)| {
            row.push_bind(*old).push_bind(*new);
        });
        insert.build().execute(&mut *db).await?;
    }
    for (table, column) in columns {
        for (from, to) in [("old", "intermediate"), ("intermediate", "new")] {
            sqlx::query(&format!(
                "UPDATE {table} SET {column} = m.{to} FROM temp.restore_changes AS m
                 WHERE {table}.{column} = m.{from}"
            ))
            .execute(&mut *db)
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn database_paths(
    database: &Path,
    original: &[BackupMediaRoot],
    effective: &[BackupMediaRoot],
) -> Result<(), BackupError> {
    let labels: HashMap<_, _> = original
        .iter()
        .zip(effective)
        .filter(|(old, new)| old.label != new.label)
        .map(|(old, new)| (old.label.as_str(), new.label.as_str()))
        .collect();
    let moved = original
        .iter()
        .zip(effective)
        .any(|(old, new)| old.path != new.path);
    if !database.exists() || (!moved && labels.is_empty()) {
        return Ok(());
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(database)
        .foreign_keys(true);
    let mut db = SqliteConnection::connect_with(&options).await?;
    let mut tx = db.begin().await?;
    sqlx::query("PRAGMA defer_foreign_keys = ON")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TEMP TABLE restore_changes (
        old TEXT PRIMARY KEY, new TEXT NOT NULL,
        intermediate TEXT UNIQUE NOT NULL DEFAULT ('swarm-restore:' || hex(randomblob(16))))",
    )
    .execute(&mut *tx)
    .await?;
    let schema: HashSet<(String, String)> = sqlx::query_as(
        "SELECT s.name, p.name FROM sqlite_master s, pragma_table_info(s.name) p WHERE s.type='table'"
    ).fetch_all(&mut *tx).await?.into_iter().collect();
    let present = |columns: &[Column]| -> Vec<Column> {
        columns
            .iter()
            .copied()
            .filter(|(table, column)| schema.contains(&(table.to_string(), column.to_string())))
            .collect()
    };

    if !labels.is_empty() {
        let mut keys = Changes::new();
        for (table, _) in present(&[
            ("library_entries", "relative_path"),
            ("deleted_library_entries", "relative_path"),
        ]) {
            let rows: Vec<(String, String)> =
                sqlx::query_as(&format!("SELECT entry_key, relative_path FROM {table}"))
                    .fetch_all(&mut *tx)
                    .await?;
            for (old_key, path) in rows {
                if let Some(new_path) = renamed_path(&path, &labels) {
                    let new_key = swarm_core::entry_key::entry_key(&new_path);
                    if new_key != old_key {
                        keys.insert(old_key, new_key);
                    }
                }
            }
        }
        let relative = present(RELATIVE_COLUMNS);
        let paths = collect_changes(&mut tx, &relative, |s| renamed_path(s, &labels)).await?;
        apply_changes(&mut tx, &relative, &paths).await?;
        apply_changes(&mut tx, &present(KEY_COLUMNS), &keys).await?;

        let picks = present(&[BUZZ_PICKS]);
        let history = collect_changes(&mut tx, &picks, |value| {
            let mut entries: Vec<serde_json::Value> = serde_json::from_str(value).ok()?;
            let mut changed = false;
            for entry in &mut entries {
                if let Some(key) = entry
                    .get("media_id")
                    .and_then(|id| id.as_str())
                    .and_then(|id| keys.get(id))
                {
                    entry["media_id"] = key.as_str().into();
                    changed = true;
                }
            }
            changed.then(|| serde_json::to_string(&entries).expect("JSON values serialize"))
        })
        .await?;
        apply_changes(&mut tx, &picks, &history).await?;
    }
    if moved {
        let mut roots: Vec<_> = original
            .iter()
            .zip(effective)
            .filter(|(old, _)| !old.path.is_empty())
            .map(|(old, new)| {
                let source = old.path.replace('\\', "/");
                let windows = source.as_bytes().get(1) == Some(&b':') || source.starts_with("//");
                (
                    source.trim_end_matches('/').to_owned(),
                    new.path.as_str(),
                    windows,
                )
            })
            .collect();
        // An unchanged, nested root also wins over its relocated parent.
        roots.sort_by_key(|(old, _, _)| std::cmp::Reverse(old.len()));
        let absolute = present(ABSOLUTE_COLUMNS);
        let paths = collect_changes(&mut tx, &absolute, |s| moved_path(s, &roots)).await?;
        apply_changes(&mut tx, &absolute, &paths).await?;
    }
    tx.commit().await?;
    db.close().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::joined;

    #[test]
    fn moved_paths_use_the_new_machines_separators() {
        assert_eq!(joined("Z:\\", "Movies/a b.mkv", '\\'), "Z:\\Movies\\a b.mkv");
        assert_eq!(joined("Z:/media/", "a/b.srt", '\\'), "Z:\\media\\a\\b.srt");
        assert_eq!(joined("\\\\nas\\media", "a.mkv", '\\'), "\\\\nas\\media\\a.mkv");
        assert_eq!(joined("/Volumes/media", "a/b.mkv", '/'), "/Volumes/media/a/b.mkv");
        assert_eq!(joined("/", "a.mkv", '/'), "/a.mkv");
        assert_eq!(joined("/mnt/x", "", '/'), "/mnt/x");
    }
}

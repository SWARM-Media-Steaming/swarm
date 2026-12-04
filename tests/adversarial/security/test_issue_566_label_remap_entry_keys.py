#!/usr/bin/env python3
"""Issue #566 (Backup & Import), security: a root LABEL rename must keep
catalog keys consistent, or likes/buzz/progress silently detach.

Quoted requirements:
- "Rewrite stored paths so they match, including: ... anything prefixed
  with a root label, if labels change"
- "the library, likes and buzz history match A" / "Whisper and credits
  progress are intact"

`entry_key = sha256(lowercased relative path)[:24]`
(`crates/swarm-core/src/entry_key.rs`), and every continuity table
(`library_entries`, `subtitle_tracks`, `transcription_jobs`,
`entry_likes`, ...) is keyed by it. `remap_database_paths` in
`apps/server/src/backup.rs` rewrites the `{old_label}/`-prefixed
`relative_path` values on a label rename but leaves `entry_key` stale, so
after `--map-label Movies=Films` the row reads
`('Films/film.mkv', key=hash('movies/film.mkv'))`. The next scan derives
`hash('films/film.mkv')`, misses every renamed row, and the likes,
subtitle and progress rows keyed by the stale key no longer resolve.

This test drives the REAL `swarm-backup` binary (same `backup.rs` module
the GUI commands use): back up a fixture install, restore with
`--map-label`, and require every renamed row's `entry_key` to equal the
key derived from its NEW path. It fails while the remap leaves stale keys.
"""

from __future__ import annotations

import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
BACKUP_RS = ROOT / "apps/server/src/backup.rs"
PASSWORD = "correct-horse-9"
OLD_LABEL = "Movies"
NEW_LABEL = "Films"
OLD_ROOT = "/mnt/old-machine/media"
OLD_REL = f"{OLD_LABEL}/film.mkv"
NEW_REL = f"{NEW_LABEL}/film.mkv"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def entry_key(relative_path: str) -> str:
    """Byte-exact replica of swarm_core::entry_key for ASCII paths."""
    normalized = relative_path.replace("\\", "/").lower()
    return hashlib.sha256(normalized.encode()).hexdigest()[:24]


def run(
    *argv, env_extra: dict | None = None, cwd: str | None = None
) -> subprocess.CompletedProcess:
    env = dict(os.environ)
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [str(a) for a in argv],
        capture_output=True,
        text=True,
        env=env,
        cwd=cwd,
    )


def binary() -> Path:
    override = os.environ.get("SWARM_BACKUP_BIN")
    if override:
        candidate = Path(override)
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
        fail(f"SWARM_BACKUP_BIN={override!r} is not executable")
    candidate = ROOT / "target" / "debug" / "swarm-backup"
    try:
        if (
            candidate.is_file()
            and candidate.stat().st_mtime >= BACKUP_RS.stat().st_mtime
        ):
            return candidate
    except OSError:
        pass
    print("building swarm-backup ...", flush=True)
    build = run("cargo", "build", "--bin", "swarm-backup", cwd=str(ROOT))
    if build.returncode != 0 or not candidate.is_file():
        fail(f"could not build swarm-backup:\n{build.stderr[-4000:]}")
    return candidate


def fixture_source() -> tuple[tempfile.TemporaryDirectory, Path]:
    tmp = tempfile.TemporaryDirectory(prefix="swarm-sec-label-src-")
    src = Path(tmp.name) / "src"
    src.mkdir()
    (src / "settings.json").write_text(
        json.dumps(
            {
                "media_roots": [
                    {
                        "label": OLD_LABEL,
                        "path": OLD_ROOT,
                        "asset_type": "movies",
                    }
                ]
            }
        )
    )
    con = sqlite3.connect(src / "library.sqlite")
    con.execute(
        "CREATE TABLE library_entries (entry_key TEXT PRIMARY KEY,"
        " relative_path TEXT NOT NULL UNIQUE)"
    )
    con.execute(
        "CREATE TABLE subtitle_tracks (entry_key TEXT NOT NULL,"
        " id TEXT NOT NULL, file_path TEXT NOT NULL,"
        " PRIMARY KEY (entry_key, id))"
    )
    con.execute(
        "CREATE TABLE scan_manifest (scan_id TEXT, relative_path TEXT,"
        " absolute_path TEXT)"
    )
    con.execute(
        "CREATE TABLE deleted_library_entries (entry_key TEXT,"
        " relative_path TEXT)"
    )
    con.execute(
        "CREATE TABLE entry_likes (entry_key TEXT NOT NULL,"
        " device_id TEXT NOT NULL,"
        " PRIMARY KEY (entry_key, device_id))"
    )
    con.execute(
        "INSERT INTO library_entries VALUES (?, ?)",
        (entry_key(OLD_REL), OLD_REL),
    )
    con.execute(
        "INSERT INTO subtitle_tracks VALUES (?, ?, ?)",
        (entry_key(OLD_REL), "whisper-en", f"{OLD_ROOT}/film.en.vtt"),
    )
    con.execute(
        "INSERT INTO scan_manifest VALUES (?, ?, ?)",
        ("s", OLD_REL, f"{OLD_ROOT}/film.mkv"),
    )
    con.execute(
        "INSERT INTO entry_likes VALUES (?, ?)", (entry_key(OLD_REL), "tv1")
    )
    con.commit()
    con.close()
    return tmp, src


def main() -> None:
    print("Testing issue #566: label remap keeps catalog keys (real binary)...")
    exe = binary()
    src_tmp, src = fixture_source()
    archive = Path(src_tmp.name) / "take.swarmbak"
    backup = run(
        exe,
        "--data-dir",
        src,
        "backup",
        "--out",
        archive,
        env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
    )
    if backup.returncode != 0 or not archive.is_file():
        fail(f"fixture backup failed:\n{backup.stderr[-2000:]}")

    dst_tmp = tempfile.TemporaryDirectory(prefix="swarm-sec-label-dst-")
    dst = Path(dst_tmp.name) / "dst"
    dst.mkdir()
    restore = run(
        exe,
        "--data-dir",
        dst,
        "restore",
        archive,
        "--map-label",
        f"{OLD_LABEL}={NEW_LABEL}",
        "--file-only-secrets",
        env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
    )
    if restore.returncode != 0:
        fail(f"fixture restore failed:\n{restore.stderr[-2000:]}")

    expected = entry_key(NEW_REL)
    con = sqlite3.connect(dst / "library.sqlite")
    try:
        rows = con.execute(
            "SELECT entry_key, relative_path FROM library_entries"
        ).fetchall()
        if len(rows) != 1 or rows[0][1] != NEW_REL:
            fail(f"expected one row at {NEW_REL!r}, got {rows!r}")
        if rows[0][0] != expected:
            fail(
                "stale entry_key after label rename: "
                f"relative_path={rows[0][1]!r} but entry_key={rows[0][0]!r} "
                f"(key derived from the new path is {expected!r}); likes, "
                "subtitle and progress rows keyed by the old key no longer "
                "resolve"
            )
        likes = con.execute("SELECT entry_key FROM entry_likes").fetchall()
        if [r[0] for r in likes] != [expected]:
            fail(f"entry_likes still keyed by a stale key: {likes!r}")
        subs = con.execute(
            "SELECT entry_key FROM subtitle_tracks"
        ).fetchall()
        if [r[0] for r in subs] != [expected]:
            fail(f"subtitle_tracks still keyed by a stale key: {subs!r}")
        print(f"OK renamed row carries key {expected} for {NEW_REL}")
    finally:
        con.close()
        src_tmp.cleanup()
        dst_tmp.cleanup()
    print("PASS: issue #566 label remap keeps catalog keys")


if __name__ == "__main__":
    main()

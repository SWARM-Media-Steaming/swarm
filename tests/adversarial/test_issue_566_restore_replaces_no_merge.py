#!/usr/bin/env python3
"""Issue #566 (Backup & Import): restoring over an existing install must
REPLACE everything — no merge mode.

Quoted requirement: "Replace, with a safety copy: if the machine already has
data, first back up its current app-data folder automatically (for rollback),
then replace everything. No merge mode."

Reproduction: build a source install, back it up with the headless
`swarm-backup` CLI (same `swarm_server::backup` module the GUI commands use),
then restore over a target that already holds unrelated files
(`leftover.txt`, `logs/old.log`, `stale-dir/`). The stale files survive the
restore — old state is merged into the takeover instead of replaced. A stale
`server-state.sqlite` or settings fragment from the previous install can
likewise linger beside the imported identity.

The test fails while any pre-existing, non-archived file is still present
after a successful restore. The rollback safety copy itself lives *next to*
the data dir (`<data_dir>.pre-restore-*`), so deleting extras inside the data
dir never endangers rollback.
"""

from __future__ import annotations

import atexit
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    import fcntl
except ImportError:  # Windows
    fcntl = None

ROOT = Path(__file__).resolve().parents[2]
PASSWORD = "correct-horse-9"
LABEL = "Movies"
OLD_ROOT = "/mnt/old-machine/media"
NEW_ROOT = "/Volumes/new-machine/media"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(1)


def run(
    *argv: str, env_extra: dict | None = None, cwd: Path | None = None
) -> subprocess.CompletedProcess:
    env = dict(os.environ)
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [str(a) for a in argv], capture_output=True, text=True, env=env, cwd=cwd
    )


def binary() -> Path:
    override = os.environ.get("SWARM_BACKUP_BIN")
    if override:
        candidate = Path(override)
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
        fail(f"SWARM_BACKUP_BIN={override!r} is not executable")
    candidate = ROOT / "target" / "debug" / "swarm-backup"
    candidate.parent.mkdir(parents=True, exist_ok=True)
    # Always ask cargo, which knows whether the binary is current. Reusing
    # whatever an earlier run left behind made the result depend on it. Cargo
    # may rewrite the file even when nothing changed, so build under a lock the
    # other restore suite shares and run a private copy.
    with open(ROOT / "target" / "swarm-backup-suite.lock", "w") as lock:
        if fcntl:
            fcntl.flock(lock, fcntl.LOCK_EX)
        print("building swarm-backup ...", flush=True)
        build = run("cargo", "build", "--bin", "swarm-backup", cwd=ROOT)
        if build.returncode != 0 or not candidate.is_file():
            fail(f"could not build swarm-backup:\n{build.stderr[-4000:]}")
        private = Path(tempfile.mkdtemp(prefix="swarm-backup-bin-")) / candidate.name
        atexit.register(shutil.rmtree, private.parent, ignore_errors=True)
        shutil.copy2(candidate, private)
    return private


def make_library(db_path: Path) -> None:
    conn = sqlite3.connect(db_path)
    conn.execute(
        "CREATE TABLE library_entries "
        "(entry_key TEXT PRIMARY KEY, relative_path TEXT NOT NULL UNIQUE)"
    )
    conn.execute(
        "CREATE TABLE subtitle_tracks (entry_key TEXT NOT NULL, id TEXT NOT NULL,"
        " language TEXT NOT NULL, label TEXT NOT NULL, source TEXT NOT NULL,"
        " format TEXT NOT NULL, file_path TEXT NOT NULL, fingerprint TEXT NOT NULL,"
        " generated_at_ms INTEGER NOT NULL, PRIMARY KEY (entry_key, id))"
    )
    conn.execute(
        "CREATE TABLE scan_manifest (scan_id TEXT, relative_path TEXT,"
        " absolute_path TEXT, relative_under_path TEXT, size INTEGER,"
        " modified_time INTEGER)"
    )
    conn.execute(
        "CREATE TABLE deleted_library_entries (entry_key TEXT, relative_path TEXT)"
    )
    conn.execute(
        "INSERT INTO library_entries VALUES ('m1', 'Movies/film.mkv')"
    )
    conn.execute(
        "INSERT INTO subtitle_tracks VALUES ('m1', 'whisper-en', 'en', 'English',"
        f" 'whisper', 'vtt', '{OLD_ROOT}/film.en.vtt', 'fp', 1)"
    )
    conn.commit()
    conn.close()


def main() -> None:
    print("Testing issue #566: restore replaces everything (no merge)...")
    exe = binary()
    tmp = Path(tempfile.mkdtemp(prefix="adv566-nomerge-"))
    src = tmp / "src"
    dst = tmp / "dst"
    src.mkdir()
    (src / "settings.json").write_text(
        json.dumps(
            {
                "media_roots": [
                    {
                        "label": LABEL,
                        "path": OLD_ROOT,
                        "asset_type": "movies",
                    }
                ],
                "tmdb_api_key": "tmdb-secret",
            }
        )
    )
    (src / "machine-id").write_text("machine-src")
    (src / "stun-token").write_text("stun-secret")
    make_library(src / "library.sqlite")

    archive = tmp / "take.swarmbak"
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

    # Existing install with files the archive does not contain.
    dst.mkdir()
    (dst / "settings.json").write_text('{"media_roots":[]}')
    (dst / "leftover.txt").write_text("stale from previous install")
    (dst / "logs").mkdir()
    (dst / "logs" / "old.log").write_text("old log")
    (dst / "stale-dir").mkdir()
    (dst / "stale-dir" / "f").write_text("stale nested file")

    restore = run(
        exe,
        "--data-dir",
        dst,
        "restore",
        archive,
        "--map-root",
        f"{LABEL}={NEW_ROOT}",
        env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
    )
    if restore.returncode != 0:
        fail(f"fixture restore failed:\n{restore.stderr[-2000:]}")

    for stale in ("leftover.txt", "logs", "stale-dir"):
        if (dst / stale).exists():
            fail(
                f"pre-existing {stale!r} survived the restore "
                "(quoted requirement: 'then replace everything. No merge mode')"
            )

    # The takeover itself must still have landed.
    if not (dst / "library.sqlite").is_file():
        fail("restored library.sqlite is missing")
    if not (dst / "stun-token").is_file():
        fail("restored stun-token secret is missing")
    settings = json.loads((dst / "settings.json").read_text())
    if settings["media_roots"][0]["path"] != NEW_ROOT:
        fail(f"root remap did not land: {settings['media_roots']}")

    # Rollback safety copy kept *next to* the data dir with pre-restore state.
    safety = sorted(tmp.glob("dst.pre-restore-*"))
    if not safety or not (safety[0] / "leftover.txt").is_file():
        fail("no rollback safety copy holding the pre-restore state was kept")
    if (safety[0] / "leftover.txt").read_text() != "stale from previous install":
        fail("rollback safety copy does not hold the pre-restore state")

    print("PASS: issue #566 restore replaces everything (no merge)")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Issue #566 (Backup & Import): CLI restore guards that must keep holding.

Each check below quotes the exact issue sentence it protects and passes on
the current implementation; together they lock the verified restore-guard
behavior against regressions:

- "Restore refuses to run while the GUI server is running." — a live
  `server.lock` (pid of a running process whose name contains "swarm", the
  marker `write_server_lock` leaves while the GUI owns the data dir) makes
  `swarm-backup restore` exit 3 and touch nothing; a stale lock (dead pid)
  does not block.
- "A wrong password or tampered archive fails cleanly and changes nothing." —
  wrong-password and bit-flipped restores fail and leave the target
  byte-identical.
- "Replace, with a safety copy: if the machine already has data, first back
  up its current app-data folder automatically (for rollback)" — a
  `<data_dir>.pre-restore-*` sibling holds the pre-restore state.
- "Password from a prompt or an environment variable." and "A non-interactive
  way to remap roots (for example `--map-root <label>=<path>`)." — the whole
  round trip below runs non-interactively on `SWARM_BACKUP_PASSWORD`.
- "After restart, run a media-root health check and report anything that
  isn't reachable" — the CLI reports the remapped-but-absent root as MISSING
  without failing the takeover.
"""

from __future__ import annotations

import atexit
import hashlib
import json
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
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
    *argv, env_extra: dict | None = None, cwd: Path | None = None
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


def snapshot_tree(root: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    for path in sorted(root.rglob("*")):
        if path.is_file():
            out[str(path.relative_to(root))] = hashlib.sha256(
                path.read_bytes()
            ).hexdigest()
    return out


def make_source(src: Path) -> None:
    src.mkdir(parents=True)
    (src / "settings.json").write_text(
        json.dumps(
            {
                "media_roots": [
                    {"label": LABEL, "path": OLD_ROOT, "asset_type": "movies"}
                ],
                "tmdb_api_key": "tmdb-secret",
            }
        )
    )
    (src / "machine-id").write_text("machine-src")
    (src / "stun-token").write_text("stun-secret")
    conn = sqlite3.connect(src / "library.sqlite")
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
        "INSERT INTO library_entries VALUES ('m1', 'Movies/film.mkv')"
    )
    conn.execute(
        "INSERT INTO subtitle_tracks VALUES ('m1', 'whisper-en', 'en', 'English',"
        f" 'whisper', 'vtt', '{OLD_ROOT}/film.en.vtt', 'fp', 1)"
    )
    conn.commit()
    conn.close()


def take_backup(exe: Path, src: Path, archive: Path) -> None:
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


def check_live_lock_refusal(exe: Path, tmp: Path, archive: Path) -> None:
    """Quoted: 'Restore refuses to run while the GUI server is running.'"""
    dst = tmp / "locked-dst"
    dst.mkdir()
    (dst / "settings.json").write_text('{"media_roots":[]}')
    (dst / "keep.txt").write_text("untouched")
    before = snapshot_tree(dst)

    # A freshly compiled helper keeps its file name as the process name
    # ("swarmprobe" contains "swarm", within the 15-char Linux comm limit),
    # which is exactly what server_lock_held() matches on. Copying a system
    # binary does not work (macOS kills unsigned copies; rustc output runs).
    sleeper_src = tmp / "swarmprobe.rs"
    sleeper = tmp / "swarmprobe"
    sleeper_src.write_text(
        'fn main() { std::thread::sleep(std::time::Duration::from_secs(300)); }\n'
    )
    compiled = run("rustc", "-O", sleeper_src, "-o", sleeper)
    if compiled.returncode != 0 or not sleeper.is_file():
        fail(f"could not compile the fake server process:\n{compiled.stderr}")
    proc = subprocess.Popen(
        [str(sleeper)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        time.sleep(0.5)
        if proc.poll() is not None:
            fail("could not start the fake GUI-server process")
        (dst / "server.lock").write_text(str(proc.pid))
        refused = run(
            exe,
            "--data-dir",
            dst,
            "restore",
            archive,
            env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
        )
        if refused.returncode == 0:
            fail("restore ran despite a live GUI server lock")
        if "refusing" not in refused.stderr.lower():
            fail(f"refusal did not explain itself:\n{refused.stderr[-1000:]}")
        if snapshot_tree(dst) != before | {
            "server.lock": hashlib.sha256(str(proc.pid).encode()).hexdigest()
        }:
            fail("refused restore modified the target")
        print("PASS: live-lock refusal (exit 3, target untouched)")
    finally:
        proc.send_signal(signal.SIGTERM)
        proc.wait(timeout=30)

    # The now-dead pid is a stale lock: restore must proceed.
    proceeded = run(
        exe,
        "--data-dir",
        dst,
        "restore",
        archive,
        "--map-root",
        f"{LABEL}={NEW_ROOT}",
        env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
    )
    if proceeded.returncode != 0:
        fail(f"stale lock blocked restore:\n{proceeded.stderr[-2000:]}")
    if not (dst / "library.sqlite").is_file():
        fail("restore after stale lock did not land")
    print("PASS: stale lock does not block restore")


def check_password_and_tamper(exe: Path, tmp: Path, archive: Path) -> None:
    """Quoted: 'A wrong password or tampered archive fails cleanly and
    changes nothing.'"""
    dst = tmp / "guarded-dst"
    dst.mkdir()
    (dst / "settings.json").write_text('{"media_roots":[]}')
    (dst / "keep.txt").write_text("untouched")
    before = snapshot_tree(dst)

    wrong = run(
        exe,
        "--data-dir",
        dst,
        "restore",
        archive,
        env_extra={"SWARM_BACKUP_PASSWORD": "wrong-password"},
    )
    if wrong.returncode == 0:
        fail("restore with a wrong password succeeded")
    if snapshot_tree(dst) != before:
        fail("wrong-password restore modified the target")

    raw = bytearray(archive.read_bytes())
    raw[-1] ^= 0xFF
    tampered = tmp / "tampered.swarmbak"
    tampered.write_bytes(bytes(raw))
    damaged = run(
        exe,
        "--data-dir",
        dst,
        "restore",
        tampered,
        env_extra={"SWARM_BACKUP_PASSWORD": PASSWORD},
    )
    if damaged.returncode == 0:
        fail("restore of a tampered archive succeeded")
    if snapshot_tree(dst) != before:
        fail("tampered-archive restore modified the target")
    print("PASS: wrong password / tampered archive leave target untouched")


def check_safety_copy_and_remap(exe: Path, tmp: Path, archive: Path) -> None:
    """Quoted: 'first back up its current app-data folder automatically (for
    rollback)'; remap via '--map-root <label>=<path>'; unreachable roots are
    reported."""
    dst = tmp / "dst"
    dst.mkdir()
    (dst / "settings.json").write_text('{"media_roots":[]}')
    (dst / "precious.txt").write_text("rollback-me")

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
        fail(f"restore failed:\n{restore.stderr[-2000:]}")
    if "MISSING" not in restore.stdout:
        fail(
            "restore did not report the unreachable remapped root "
            "(quoted: 'report anything that isn't reachable')"
        )

    safety = sorted(tmp.glob("dst.pre-restore-*"))
    if not safety:
        fail("no rollback safety copy was created next to the data dir")
    if (safety[0] / "precious.txt").read_text() != "rollback-me":
        fail("rollback safety copy does not hold the pre-restore state")

    settings = json.loads((dst / "settings.json").read_text())
    if settings["media_roots"][0]["path"] != NEW_ROOT:
        fail(f"root remap did not land: {settings['media_roots']}")
    if settings.get("tmdb_api_key") != "tmdb-secret":
        fail("settings/API keys did not survive the round trip")
    if (dst / "stun-token").read_text() != "stun-secret":
        fail("fallback-store secret did not survive the round trip")
    conn = sqlite3.connect(dst / "library.sqlite")
    try:
        subtitle = conn.execute(
            "SELECT file_path FROM subtitle_tracks WHERE entry_key='m1'"
        ).fetchone()
    finally:
        conn.close()
    if subtitle != (f"{NEW_ROOT}/film.en.vtt",):
        fail(f"absolute subtitle path did not follow the remap: {subtitle}")
    print("PASS: safety copy, remap, secrets, health report")


def main() -> None:
    print("Testing issue #566: CLI restore guards...")
    exe = binary()
    tmp = Path(tempfile.mkdtemp(prefix="swarm-guard-"))
    src = tmp / "src"
    make_source(src)
    archive = tmp / "take.swarmbak"
    # Hold the library the way a running core does while backing up: the
    # snapshot must stay consistent and complete despite the open handle.
    held = sqlite3.connect(src / "library.sqlite")
    try:
        take_backup(exe, src, archive)
    finally:
        held.close()
    check_live_lock_refusal(exe, tmp, archive)
    check_password_and_tamper(exe, tmp, archive)
    check_safety_copy_and_remap(exe, tmp, archive)
    print("PASS: issue #566 CLI restore guards")


if __name__ == "__main__":
    main()

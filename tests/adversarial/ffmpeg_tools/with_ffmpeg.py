#!/usr/bin/env python3
"""Run a test command with an FFmpeg that SWARM can use on PATH.

Usage: with_ffmpeg.py <command> [args...]

SWARM needs `-fps_mode` (FFmpeg 5.1 or newer). A machine's own ffmpeg and
ffprobe are used when they work; otherwise pinned builds are downloaded from
PyPI and npm into target/adversarial-ffmpeg (or SWARM_TEST_TOOLS_DIR).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

EXE = ".exe" if os.name == "nt" else ""
# The same tiny encode the media server uses to call an FFmpeg compatible
# (check_media_tools in apps/server/src/lib.rs).
PROBE = [
    "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
    "color=size=64x64:rate=30", "-frames:v", "1", "-c:v", "libx264",
    "-fps_mode", "cfr", "-f", "null", "-",
]


def system_tools_work() -> bool:
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg or not shutil.which("ffprobe"):
        return False
    return subprocess.run([ffmpeg, *PROBE], capture_output=True).returncode == 0


def download(final: Path) -> None:
    # Build aside and rename, so a suite running at the same time never sees a
    # half-installed folder.
    staging = final.with_name(f"{final.name}.tmp-{os.getpid()}")
    shutil.rmtree(staging, ignore_errors=True)
    subprocess.check_call([
        sys.executable, "-m", "pip", "install", "--quiet", "--only-binary=:all:",
        "--target", str(staging / "py"), "imageio-ffmpeg==0.6.0",
    ])
    subprocess.check_call([
        shutil.which("npm") or "npm", "install", "--prefix", str(staging / "node"),
        "--no-audit", "--no-fund", "@ffprobe-installer/ffprobe@2.1.2",
    ])
    ffmpeg = next((staging / "py/imageio_ffmpeg/binaries").glob("ffmpeg-*"))
    ffprobe = subprocess.check_output(
        ["node", "-p", "require('@ffprobe-installer/ffprobe').path"],
        cwd=staging / "node",
        text=True,
    ).strip()
    (staging / "bin").mkdir()
    for name, source in (("ffmpeg", ffmpeg), ("ffprobe", ffprobe)):
        target = staging / "bin" / f"{name}{EXE}"
        shutil.copyfile(source, target)
        target.chmod(0o755)
    try:
        staging.rename(final)
    except OSError:
        if not (final / "bin").is_dir():
            raise
        shutil.rmtree(staging, ignore_errors=True)


def main() -> int:
    env = dict(os.environ)
    if not system_tools_work():
        root = Path(env.get("SWARM_TEST_TOOLS_DIR") or "target/adversarial-ffmpeg").resolve()
        final = root / "ffmpeg-7.1"
        if not (final / "bin").is_dir():
            root.mkdir(parents=True, exist_ok=True)
            download(final)
        env["PATH"] = os.pathsep.join([str(final / "bin"), env.get("PATH", "")])
    return subprocess.call(sys.argv[1:], env=env)


if __name__ == "__main__":
    sys.exit(main())

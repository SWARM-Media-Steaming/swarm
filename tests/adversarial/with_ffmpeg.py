#!/usr/bin/env python3
"""Run a test command with ffmpeg and ffprobe on PATH.

Uses the machine's own tools when it has them. Otherwise installs the locked
npm builds in ffmpeg_tools/ on first use and puts those on PATH.

Usage: with_ffmpeg.py COMMAND [ARG ...]
"""
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().with_name("ffmpeg_tools")


def installed(tool):
    script = f"process.stdout.write(require('@{tool}-installer/{tool}').path)"
    return Path(subprocess.check_output(["node", "-e", script], cwd=TOOLS, text=True))


def main():
    command = sys.argv[1:]
    if not command:
        sys.exit(__doc__)
    if shutil.which("ffmpeg") and shutil.which("ffprobe"):
        return subprocess.call(command)
    if not (TOOLS / "node_modules" / "@ffprobe-installer").is_dir():
        subprocess.check_call(["npm", "ci", "--no-audit", "--no-fund"], cwd=TOOLS)
    with tempfile.TemporaryDirectory(prefix="swarm-ffmpeg-") as bin_dir:
        for tool in ("ffmpeg", "ffprobe"):
            binary = installed(tool)
            binary.chmod(binary.stat().st_mode | 0o111)
            (Path(bin_dir) / tool).symlink_to(binary)
        env = dict(os.environ, PATH=os.pathsep.join([bin_dir, os.environ.get("PATH", "")]))
        return subprocess.call(command, env=env)


if __name__ == "__main__":
    sys.exit(main())

"""Issue #769: runs the release job's own check of the Fire TV APK.

The Android tools are stand-ins that answer as they do for the real APK; bash,
unzip and grep are the machine's. The APK has as many entries as the real one.
"""
import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TOOL = """#!/bin/bash
case "$(basename "$0") $1 $2" in
  "aapt dump badging") echo "package: name='app.swarm.tv' versionCode='1'"
    echo "native-code: 'arm64-v8a' 'armeabi-v7a' 'x86' 'x86_64'" ;;
  "aapt dump permissions") echo "uses-permission: name='android.permission.INTERNET'"
    [ -z "$EXTRA" ] || echo "uses-permission: name='$EXTRA'" ;;
  "apksigner verify --print-certs") echo "Signer #1 certificate DN: CN=SWARM" ;;
esac
"""


def check_step() -> str:
    workflow = (ROOT / ".github/workflows/release-media-server.yml").read_text()
    job = re.search(r"(?ms)^  fire-tv:\n(.*?)(?=^  \w[\w-]*:\n)", workflow).group(1)
    step = re.search(r"(?ms)^      - name: Check the signature and contents\n(.*?)(?=^      - )", job).group(1)
    return textwrap.dedent(step.split("run: |\n", 1)[1])


class ReleaseCheckTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        tools = self.dir / "sdk/build-tools/35.0.0"
        tools.mkdir(parents=True)
        for name in ("zipalign", "apksigner", "aapt"):
            (tools / name).write_text(TOOL)
            (tools / name).chmod(0o755)
        (self.dir / "out").mkdir()
        with zipfile.ZipFile(self.dir / "out/SWARM_1.0.0_fire-tv.apk", "w") as apk:
            names = ["classes.dex", "assets/credits/demo-credits.txt", "assets/credits/open-source.txt"]
            for name in names + [f"res/drawable-xhdpi-v4/item_{n:03}.png" for n in range(414)]:
                apk.writestr(name, "x")
        (self.dir / "check.sh").write_text(check_step())

    def check(self, extra_permission=""):
        env = dict(os.environ, RUNNER_TEMP=str(self.dir), ANDROID_HOME=str(self.dir / "sdk"), EXTRA=extra_permission)
        return subprocess.run(
            ["bash", "-e", str(self.dir / "check.sh")], env=env, capture_output=True, text=True, timeout=60
        )

    def test_a_good_apk_is_accepted_every_time(self):
        exits = [self.check().returncode for _ in range(20)]
        self.assertEqual([0] * 20, exits, "141 is a command stopped because grep -q closed the pipe early")

    def test_an_apk_that_asks_for_a_foreground_service_is_refused(self):
        self.assertEqual(1, self.check("android.permission.FOREGROUND_SERVICE").returncode)


if __name__ == "__main__":
    unittest.main()

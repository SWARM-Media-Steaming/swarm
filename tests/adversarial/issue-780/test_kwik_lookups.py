"""An automated check runs against the optimized code and fails if the kwik settings above do not apply."""

import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZipFile
import zlib


ROOT = Path(__file__).resolve().parents[3]
TV = ROOT / "clients/tv-android"
APK = TV / "app/build/outputs/apk/release/app-universal-release.apk"
CHECK = ROOT / "scripts/ci/check-fire-tv-kwik.mjs"


class KwikLookupTest(unittest.TestCase):
    def test_release_check_rejects_failed_reflection_with_intact_kwik(self):
        # A fresh checkout has no local.properties and the shell may not set
        # ANDROID_HOME, so give Gradle the same SDK that dexdump comes from.
        sdk = Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
                   or Path.home() / ("Library/Android/sdk" if sys.platform == "darwin" else "Android/Sdk"))
        if not APK.is_file():
            subprocess.run(["./gradlew", ":app:assembleRelease", "-PswarmUniversalApk"], cwd=TV, check=True,
                           env={**os.environ, "ANDROID_HOME": str(sdk)})
        tools = sdk / "build-tools"
        dexdump = max(tools.glob("*/dexdump"), key=lambda p: tuple(map(int, p.parent.name.split("."))))
        command = ["node", CHECK, dexdump]
        subprocess.run([*command, APK], check=True)

        # Each field exists only on the other lookup's class. Swap the string
        # operand at one call site, preserving kwik's declarations and readers.
        # getDeclaredField then throws and the caller silently keeps the default.
        timeout = "waitForNextFrameTimeout"
        window = "connectionProperties"
        lookups = {}
        with ZipFile(APK) as apk, tempfile.TemporaryDirectory() as directory:
            for name in apk.namelist():
                if not re.fullmatch(r"classes\d*\.dex", name):
                    continue
                dex = apk.read(name)
                path = Path(directory) / name
                path.write_bytes(dex)
                dump = subprocess.run([dexdump, "-d", path], stdout=subprocess.PIPE, check=True)
                for match in re.finditer(
                    rb'^([0-9a-f]+): .*\bconst-string(?:/jumbo)? v\d+, "(waitForNextFrameTimeout|connectionProperties)" // string@([0-9a-f]+)',
                    dump.stdout, re.MULTILINE,
                ):
                    field = match[2].decode()
                    self.assertNotIn(field, lookups)
                    lookups[field] = (name, int(match[1], 16), int(match[3], 16))

            for field, other in ((timeout, window), (window, timeout)):
                with self.subTest(lookup=field):
                    name, offset, index = lookups[field]
                    other_name, _, replacement = lookups[other]
                    self.assertEqual(name, other_name)
                    dex = bytearray(apk.read(name))
                    width = {0x1a: 2, 0x1b: 4}[dex[offset]]
                    operand = slice(offset + 2, offset + 2 + width)
                    self.assertEqual(index, int.from_bytes(dex[operand], "little"))
                    dex[operand] = replacement.to_bytes(width, "little")
                    dex[12:32] = hashlib.sha1(dex[32:]).digest()
                    dex[8:12] = zlib.adler32(dex[12:]).to_bytes(4, "little")
                    sample = Path(directory) / "modified.apk"
                    with ZipFile(sample, "w") as archive:
                        for entry in apk.namelist():
                            if entry.endswith(".dex"):
                                archive.writestr(entry, dex if entry == name else apk.read(entry))
                    result = subprocess.run([*command, sample], capture_output=True, text=True, timeout=60)
                    self.assertNotEqual(0, result.returncode, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()

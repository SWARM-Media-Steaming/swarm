"""Issue #740: the iPhone app must survive its own launch.

"On the simulator, a new install connects to a test server, loads its library
and plays a video."

Compose Multiplatform 1.9.3 checks the app's bundle when the first
ComposeUIViewController appears (PlistSanityCheck in its iOS sources) and throws,
which ends the app, unless CADisableMinimumFrameDurationOnPhone is true or the
app opted out. No simulator is needed to give the same answer from the bundle's
Info.plist. The opt-out is accepted too.

Run: python3 -B tests/adversarial/issue-740/test_app_opens.py
"""
import plistlib
import re
import unittest
from pathlib import Path

MOBILE = Path(__file__).resolve().parents[3] / "clients" / "mobile"


class LaunchTest(unittest.TestCase):
    def test_compose_accepts_the_bundle(self):
        info = plistlib.loads((MOBILE / "iosApp" / "Info.plist").read_bytes())
        opted_out = any(re.search(r"enforceStrictPlistSanityCheck\s*=\s*false", source.read_text())
                        for source in (MOBILE / "shared/src/iosMain").rglob("*.kt"))
        self.assertTrue(info.get("CADisableMinimumFrameDurationOnPhone") is True or opted_out,
                        "Compose stops the app at launch: Info.plist lacks CADisableMinimumFrameDurationOnPhone")


if __name__ == "__main__":
    unittest.main()

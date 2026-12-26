"""Issue #740: scripts/deploy_ios.sh when Xcode has no iOS platform.

"Each common problem gives one plain sentence saying what to do: Xcode missing,
its licence not accepted, no iOS platform, no team set, no device, ..."

Xcode carries the iOS SDK itself, so `xcrun --show-sdk-path` answers even on a
Mac where the iOS platform was never downloaded. The build is what refuses.
The script runs unchanged against Apple tools that answer as they do there.

Run: python3 -B tests/adversarial/issue-740/test_deploy_ios.py
"""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
REFUSAL = "iOS 26.1 is not installed. Please download and install the platform from Xcode > Settings > Components."

XCODEBUILD = f"""#!/bin/bash
case "$*" in
    -version) printf 'Xcode 26.1\\nBuild version 17B55\\n' ;;
    -checkFirstLaunchStatus) ;;
    -showsdks*) printf 'iOS SDKs:\\n\\tiOS 26.1 \\t-sdk iphoneos26.1\\n' ;;
    *) echo 'xcodebuild: error: {REFUSAL}' >&2; exit 70 ;;
esac
"""
XCRUN = """#!/bin/bash
[[ "$1" == --sdk ]] && { echo "/Xcode/$2.sdk"; exit; }
[[ "$1" == simctl ]] && { echo '{"devices": {}, "runtimes": []}'; exit; }
[[ "$1" == xcodebuild ]] && { shift; exec xcodebuild "$@"; }
while (( $# )); do
    [[ "$1" == --json-output ]] && cat > "$2" <<'JSON'
{"result": {"devices": [{"identifier": "A", "deviceProperties": {"name": "Phone", "developerModeStatus": "enabled"},
 "hardwareProperties": {"deviceType": "iPhone", "udid": "A"},
 "connectionProperties": {"tunnelState": "connected", "transportType": "wired", "pairingState": "paired"}}]}}
JSON
    shift
done
exit 0
"""
# What building prints with the usual device options before Xcode refuses.
BUILD = f"""#!/bin/bash
echo "Command line invocation: xcodebuild $*"
echo "2026-01-01 xcodebuild: error: Unable to find a destination matching the provided destination specifier:"
echo "    Ineligible destinations for the \\"SWARM\\" scheme:"
echo "        {{ platform:iOS, id:A, name:Phone, error:{REFUSAL} }}"
exit 70
"""


class DeployTest(unittest.TestCase):
    def test_a_missing_ios_platform_is_named(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for name in ("scripts", "bin", "clients/mobile/iosApp"):
                (folder / name).mkdir(parents=True)
            shutil.copy(ROOT / "scripts" / "deploy_ios.sh", folder / "scripts")
            for name, text in {"bin/xcodebuild": XCODEBUILD, "bin/xcrun": XCRUN,
                               "scripts/build_ios_app.sh": BUILD}.items():
                (folder / name).write_text(text)
                (folder / name).chmod(0o755)
            ran = subprocess.run(
                ["bash", str(folder / "scripts/deploy_ios.sh")], capture_output=True, text=True, timeout=60,
                stdin=subprocess.DEVNULL,
                env={**os.environ, "PATH": f"{folder / 'bin'}:{os.environ['PATH']}", "SWARM_APPLE_TEAM_ID": "ABCDE12345"})
        said = ran.stderr.strip()
        self.assertNotEqual(ran.returncode, 0)
        self.assertRegex(said, r"(?i)platform|components", "does not say the iOS platform is missing")
        self.assertNotRegex(said, r"(?i)signing", "sends the user to the wrong place")


if __name__ == "__main__":
    unittest.main()

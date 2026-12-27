"""The release job fails if the APK is debuggable, or if the baseline profile is missing."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from zipfile import ZipFile


ROOT = Path(__file__).resolve().parents[3]
CHECK = ROOT / "scripts/ci/check-fire-tv-apk.sh"
PROFILE = "assets/dexopt/baseline.prof"

# Keep the other gates satisfied. Use real ZIP entries and the system unzip,
# so the checker sees the same path boundaries as it does for a built APK.
TOOLS = {
    "zipalign": "exit 0",
    "apksigner": "echo 'Signer #1 certificate DN: CN=SWARM'",
    "aapt": """case "$2" in
        badging) echo "package: name='app.swarm.tv'"
                 echo "native-code: 'armeabi-v7a' 'arm64-v8a'" ;;
        permissions) echo "uses-permission: name='android.permission.INTERNET'" ;;
    esac""",
    "dexdump": 'cat "$(dirname "$0")/kwik.txt"',
}


def kwik_dump():
    stream = "tech/kwik/core/stream/"
    impl = "tech/kwik/core/impl/"
    config = impl + "ClientConnectionConfig"
    manager = stream + "StreamManager"
    input_stream = stream + "StreamInputStreamImpl"
    members = [
        (input_stream, "waitForNextFrameTimeout", "J", "STATIC"),
        (impl + "QuicClientConnectionImpl$BuilderImpl", "connectionProperties", f"L{config};", "PRIVATE"),
        (input_stream, "receiveBuffer", f"L{stream}ReceiveBuffer;", "PRIVATE"),
        (input_stream, "addMonitor", "Ljava/lang/Object;", "PRIVATE"),
        (stream + "QuicStreamImpl", "streamManager", f"L{manager};", "PRIVATE"),
        (stream + "QuicStreamImpl", "outputClosed", "Z", "PRIVATE"),
        (manager, "streams", "Ljava/util/Map;", "PRIVATE"),
        (config, "setMaxConnectionBufferSize", "(J)V", "PUBLIC"),
        (config, "maxConnectionBufferSize", "()J", "PUBLIC"),
        (manager, "updateConnectionFlowControl", "(I)V", "PUBLIC"),
        (stream + "ReceiveBuffer", "readOffset", "()J", "PUBLIC"),
    ]
    for name in ("largestOffsetReceived", "finalSize"):
        members.append((input_stream, name, "J", "PRIVATE"))
    for name in ("closed", "reset", "aborted"):
        members.append((input_stream, name, "Z", "PRIVATE"))
    for owner, name, descriptor, access in members:
        yield f"  Class descriptor  : 'L{owner};'"
        yield f"      name          : '{name}'"
        yield f"      type          : '{descriptor}'"
        yield f"      access        : 0x0000 ({access})"
        if not descriptor.startswith("("):
            op = "sget-wide v0" if access == "STATIC" else "iget v0, v1"
            yield f"000000: 0000 0000 |0000: {op}, L{owner};.{name}:{descriptor} // field@0000"


class BaselineLocationTest(unittest.TestCase):
    def test_only_a_profile_at_the_android_asset_path_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            sdk = Path(directory)
            tools = sdk / "build-tools/35.0.0"
            tools.mkdir(parents=True)
            for name, body in TOOLS.items():
                tool = tools / name
                tool.write_text("#!/bin/bash\n" + body + "\n")
                tool.chmod(0o755)
            (tools / "kwik.txt").write_text("\n".join(kwik_dump()))

            apk = sdk / "fire-tv.apk"
            for label, path, expected in (
                ("installed profile", PROFILE, 0),
                ("backup only", "assets/backup/" + PROFILE, 1),
            ):
                with self.subTest(label=label):
                    with ZipFile(apk, "w") as archive:
                        archive.writestr("classes.dex", b"dex")
                        archive.writestr("assets/credits/open-source.txt", b"licences")
                        archive.writestr("assets/credits/demo-credits.txt", b"credits")
                        archive.writestr(PROFILE + "m", b"prm\x00002\x00")
                        archive.writestr(path, b"pro\x00010\x00")
                    result = subprocess.run(
                        ["bash", str(CHECK), str(apk)],
                        env=dict(os.environ, ANDROID_HOME=str(sdk)),
                        capture_output=True, text=True, timeout=30,
                    )
                    self.assertEqual(expected, result.returncode, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()

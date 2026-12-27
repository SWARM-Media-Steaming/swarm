"""Issue #740: the documented simulator command has to end with SWARM open.

"A `--simulator` option runs the app on a simulator with no Apple account."
"One command builds the Rust framework, the shared Kotlin code and the app."

Runs scripts/deploy_ios.sh --simulator as the instructions say, with the
installed Xcode, then opens the app the way the project's own UI test does.
The app only sends its public fingerprint to the test server once it got its
identity from the Keychain and its first screen is looking for servers, so that
request is the proof that it opened. It has to be running after that too.

The app has the test server's port built in, and the simulator is shared, so
this runs alone: it waits for any other checkout's simulator run to finish.

Run: python3 -B tests/adversarial/security/issue_740_simulator/test_simulator.py
"""
import http.server
import json
import os
import re
import subprocess
import sys
import threading
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
APP = "app.swarm.mobile"
HOME = Path.home()
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "scripts" / "ci"))
import ios_simulator  # noqa: E402


def simctl(*arguments, check=False):
    return subprocess.run(["xcrun", "simctl", *arguments], capture_output=True, text=True, check=check, timeout=300)


def booted():
    runtimes = json.loads(simctl("list", "devices", "available", "--json", check=True).stdout)["devices"]
    return {device["udid"] for devices in runtimes.values() for device in devices if device["state"] == "Booted"}


def environment():
    """What the install guide has the user set up."""
    env = {name: value for name, value in os.environ.items() if name != "SDKROOT"}
    # Another Rust ahead of rustup's has no iOS targets.
    env["PATH"] = f"{HOME / '.cargo/bin'}:{env['PATH']}"
    sdk = HOME / "Library/Android/sdk"
    if sdk.is_dir():
        env.setdefault("ANDROID_HOME", str(sdk))
    return env


class SimulatorTest(unittest.TestCase):
    def test_the_documented_command_ends_with_swarm_open(self):
        # Added first, so it is released only after every other cleanup has run.
        self.addCleanup(ios_simulator.exclusive().close)
        before = booted()
        self.addCleanup(lambda: [simctl("shutdown", device) for device in booted() - before])
        ran = subprocess.run(["scripts/deploy_ios.sh", "--simulator"], cwd=ROOT, env=environment(),
                             capture_output=True, text=True, timeout=1500, stdin=subprocess.DEVNULL)
        said = [line for line in (ran.stdout + ran.stderr).splitlines() if re.search(r"(?i)error[:\[]|trap|failed", line)]
        self.assertEqual(ran.returncode, 0, "\n".join([*said[-8:], ran.stderr[-300:]]))
        phone = next(device for device in booted() if simctl("get_app_container", device, APP).returncode == 0)
        self.addCleanup(simctl, "terminate", phone, APP)

        opened = threading.Event()

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                if re.fullmatch("/[0-9a-f]{64}", self.path):
                    opened.set()
                self.send_error(404)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 48173), Handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        simctl("launch", "--terminate-running-process", phone, APP, "--test-peer", check=True)
        self.assertTrue(opened.wait(60), "SWARM did not get past opening its identity")
        time.sleep(5)
        running = simctl("spawn", phone, "launchctl", "list").stdout
        self.assertIn(f"UIKitApplication:{APP}", running, "SWARM closed after launch")


if __name__ == "__main__":
    unittest.main()

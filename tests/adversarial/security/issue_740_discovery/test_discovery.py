"""Issue #740: a device on the same Wi-Fi must not be able to close the iPhone app.

"Find servers with Bonjour (`_swarm-peer._udp`), and allow entering an IP address."

Anyone on the network can advertise that service, and the app reads each
advertisement before anything is trusted, every time it comes to the front.
The app's real Bonjour.swift is built for this Mac and meets hostile
advertisements that are registered with the local mDNS service for this machine
only. An ordinary server beside them has to be found.

Run: python3 -B tests/adversarial/security/issue_740_discovery/test_discovery.py
"""
import secrets
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BONJOUR = HERE.parents[3] / "clients" / "mobile" / "iosApp" / "Bonjour.swift"


def txt(*entries):
    return b"".join(bytes([len(entry)]) + entry for entry in entries).hex()


class DiscoveryTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        folder = Path(temporary.name)
        swiftc = ["xcrun", "--sdk", "macosx", "swiftc", "-swift-version", "5", "-suppress-warnings"]
        subprocess.run([*swiftc, "-parse-as-library", "-module-name", "SwarmKit", "-emit-module", "-emit-library",
                        "-static", "-o", "libSwarmKit.a", str(HERE / "SwarmKit.swift")], cwd=folder, check=True)
        (folder / "main.swift").write_text((HERE / "driver.swift").read_text())
        subprocess.run([*swiftc, "-I", ".", "main.swift", str(BONJOUR), "libSwarmKit.a", "-o", "driver"],
                       cwd=folder, check=True)
        cls.driver = str(folder / "driver")

    def test_a_hostile_advertisement_leaves_the_app_running(self):
        pin = secrets.token_hex(32).encode()
        cases = {
            # First, so that a failure below is the hostile record's doing.
            "no hostile server": "none",
            "a key without a value": txt(b"fingerprint"),
            "a key without a value beside the usual ones":
                txt(b"fingerprint=" + pin, b"peer_port=9", b"pair_port=9", b"flag"),
            "ports that do not fit": txt(b"fingerprint=" + pin, b"peer_port=99999999999", b"pair_port=-1"),
            "values that are not text": txt(b"fingerprint=\xff\xfe", b"peer_port=\xff", b"pair_port=9", b"name=\xff"),
        }
        for case, record in cases.items():
            with self.subTest(case):
                home = secrets.token_hex(32)
                ran = subprocess.run([self.driver, record, home], capture_output=True, text=True, timeout=60)
                self.assertEqual(ran.returncode, 0, f"the app was closed: {ran.stderr.strip()[-300:]}")
                self.assertIn(f"found {home}", ran.stdout.splitlines(), "the ordinary server was not found")


if __name__ == "__main__":
    unittest.main()

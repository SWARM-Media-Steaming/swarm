"""Issue #773: the iOS video check must still fail when playback never starts.

Runs the repository's simulator harness and its own UI test, but freezes the
test server just before Play is tapped. The app then stays on the loading screen
with the clock at 0:00, so testPinnedLibraryAndVideo has to fail. A pass means
CI went green by no longer checking playback.

Needs macOS with Xcode and an iOS simulator runtime, the Android SDK and Java.
Uses the harness's fixed port and target/test.mp4, so it runs alone.
"""
from datetime import datetime, timedelta
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "scripts" / "ci"))
import ios_simulator  # noqa: E402

TEST = "testPinnedLibraryAndVideo"
CASE = f"-[SWARMUITests.OnboardingTests {TEST}]"
PEER = "target/debug/examples/test_peer"


def write_stand_in_video(path):
    # The frozen server never sends it, so its contents do not matter.
    Path(path).parent.mkdir(exist_ok=True)
    Path(path).write_bytes(bytes(65536))


class StuckLoadingTest(unittest.TestCase):
    def test_video_check_fails_when_playback_never_starts(self):
        os.chdir(ROOT)
        os.environ.setdefault("ANDROID_HOME", str(Path.home() / "Library/Android/sdk"))
        subprocess.run(["cargo", "build", "--locked", "-p", "swarm-p2p", "--example", "test_peer"], check=True)
        built = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug/examples/test_peer"

        real_run, real_popen, real_make = subprocess.run, subprocess.Popen, ios_simulator.make_video
        peers, lines, frozen_at = [], [], []

        class Peer(real_popen):
            def __init__(self, args, *rest, **options):
                is_peer = isinstance(args, list) and args[0] == PEER
                if is_peer:
                    args = [str(built), *args[1:]]
                super().__init__(args, *rest, **options)
                if is_peer:
                    peers.append(self)

        def run(args, *rest, **options):
            if not (isinstance(args, list) and args[0] == "scripts/build_ios_app.sh"):
                return real_run(args, *rest, **options)
            command = [*args, f"-only-testing:SWARMUITests/OnboardingTests/{TEST}"]
            # A terminal keeps xcodebuild's progress arriving line by line.
            ours, theirs = os.openpty()
            build = real_popen(command, stdout=theirs, stderr=theirs, close_fds=True)
            os.close(theirs)
            with open(ours, "r", errors="replace") as output:
                try:
                    for line in output:
                        lines.append(line.rstrip())
                        # The library is loaded and Play has not been tapped yet.
                        if not frozen_at and 'affecting "Test Pattern"' in line:
                            os.kill(peers[0].pid, signal.SIGSTOP)
                            frozen_at.append(datetime.now())
                except OSError:
                    pass  # How a terminal reports that the other end closed.
            build.wait()
            if frozen_at:
                os.kill(peers[0].pid, signal.SIGCONT)
            return subprocess.CompletedProcess(command, build.returncode)

        ios_simulator.make_video = write_stand_in_video
        subprocess.run, subprocess.Popen = run, Peer
        started = time.monotonic()
        try:
            ios_simulator.main()
        finally:
            subprocess.run, subprocess.Popen, ios_simulator.make_video = real_run, real_popen, real_make

        log = "\n".join(lines)
        case_log = log[max(log.find(f"{TEST}]' started"), 0):]
        print(f"{time.monotonic() - started:.0f}s\n" + "\n".join(
            line for line in case_log.splitlines()
            if re.search(r"Test Case|error:|Tap |Synthesize", line)))

        verdicts = re.findall(rf"Test Case '{re.escape(CASE)}' (passed|failed)", log)
        self.assertTrue(verdicts, "The UI test did not run:\n" + log[-6000:])
        self.assertTrue(frozen_at, "The server was never frozen:\n" + case_log[-6000:])

        # The freeze only proves anything if it happened before Play was tapped.
        start = re.search(r"Start Test at (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d+)", case_log)
        play = re.search(r'affecting "Play" Button\s*\n\s*t =\s*([\d.]+)s\s+Synthesize event', case_log)
        self.assertTrue(start and play, "The UI test never tapped Play:\n" + case_log[-6000:])
        tapped = datetime.fromisoformat(start[1]) + timedelta(seconds=float(play[1]))
        self.assertLess(frozen_at[0], tapped, "Inconclusive: the server was frozen after Play was tapped.")

        self.assertEqual(verdicts[-1], "failed", "The video check passed although playback never started.")


if __name__ == "__main__":
    unittest.main()

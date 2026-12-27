"""Two checkouts on one machine must not use the simulator at once.

Run: python3 -B scripts/ci/ios_simulator_test.py
"""
import os
import subprocess
import sys
import tempfile
import unittest

import ios_simulator

# Another process, as another checkout's run is. It reports instead of waiting.
TRY = """
import fcntl, sys
with open(sys.argv[1], "a") as lock:
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        sys.exit(3)
"""


class ExclusiveTest(unittest.TestCase):
    def test_a_second_run_is_kept_out_until_the_first_is_done(self):
        with tempfile.TemporaryDirectory() as folder:
            path = os.path.join(folder, "lock")

            def other_run():
                return subprocess.run([sys.executable, "-c", TRY, path]).returncode

            with ios_simulator.exclusive(path):
                self.assertEqual(other_run(), 3)
            self.assertEqual(other_run(), 0)


if __name__ == "__main__":
    unittest.main()

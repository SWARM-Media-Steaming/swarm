"""Issue #666: the rollout availability check must survive one failed answer.

Quoted requirement: "The deploy workflow polls `/health` and `/api/v1/demo` over
public HTTPS during the rollout and records the longest gap in the run summary.
It reports a failure if the gap is over 10 seconds."
"""
import http.server
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "deploy/scripts/watch-availability.py"
OUTAGE_SECONDS, LIMIT_SECONDS = 3.0, 1.0


class Service(http.server.ThreadingHTTPServer):
    """A healthy service whose very first answer on one path fails."""

    def __init__(self, first_failure):
        super().__init__(("127.0.0.1", 0), Handler)
        self.pending_failure = first_failure
        self.down = self.demo_offline = False
        self.lock = threading.Lock()


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        service = self.server
        with service.lock:
            failed = service.down or self.path == service.pending_failure
            if self.path == service.pending_failure:
                service.pending_failure = None
        available = b"false" if service.demo_offline else b"true"
        self.send_response(503 if failed else 200)
        self.end_headers()
        self.wfile.write(b"ok" if self.path == "/health" else b'{"available": %s}' % available)

    def log_message(self, *args):
        pass


class AvailabilityBlipTests(unittest.TestCase):
    def test_one_failed_answer_before_the_rollout_does_not_hide_a_long_outage(self):
        cases = (
            # path whose first answer fails, what then breaks during the rollout
            ("/health", "down"),
            ("/api/v1/demo", "demo_offline"),
        )
        for path, outage in cases:
            with self.subTest(first_failure=path, outage=outage), tempfile.TemporaryDirectory() as temp:
                service = Service(path)
                self.addCleanup(service.server_close)
                self.addCleanup(service.shutdown)
                threading.Thread(target=service.serve_forever, daemon=True).start()
                state = Path(temp, "state")
                watcher = subprocess.Popen(
                    [sys.executable, "-B", str(SCRIPT), "watch", str(state), "--demo", "--interval", "0.1",
                     "--base-url", f"http://127.0.0.1:{service.server_port}"])
                self.addCleanup(watcher.wait)
                self.addCleanup(watcher.kill)
                # The workflow waits up to 20 s for the first answers, then deploys.
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline and not any(
                        (state / name).exists() for name in ("ready", "result.json")):
                    time.sleep(0.05)
                time.sleep(0.5)
                setattr(service, outage, True)
                time.sleep(OUTAGE_SECONDS)
                setattr(service, outage, False)
                time.sleep(0.5)
                report = subprocess.run(
                    [sys.executable, "-B", str(SCRIPT), "report", str(state), "--limit", str(LIMIT_SECONDS)],
                    env={**os.environ, "GITHUB_STEP_SUMMARY": str(Path(temp, "summary"))},
                    capture_output=True, text=True, timeout=60)
                self.assertNotEqual(
                    report.returncode, 0,
                    f"a {OUTAGE_SECONDS:g} s outage passed a {LIMIT_SECONDS:g} s limit: {report.stdout}")
                recorded = re.findall(r"([\d.]+) s\b", Path(temp, "summary").read_text())
                self.assertGreaterEqual(max(map(float, recorded), default=0), OUTAGE_SECONDS - 0.5)


if __name__ == "__main__":
    unittest.main()

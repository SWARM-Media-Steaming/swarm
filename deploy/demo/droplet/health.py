#!/usr/bin/env python3
"""A tiny public health answer for the DigitalOcean uptime check.

``GET /healthz`` is 200 only when the SWARM Server on this machine is serving
and connected to the SWARM service. It is 503 when the server is stopped,
refused by its sign-in, or not connected. The body says only ``ok`` or ``down``
with a short reason. Nothing else about the server is exposed. Standard library only.
"""
import http.server
import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request

LOCAL_HEALTH_URL = os.environ.get("SWARM_DEMO_LOCAL_HEALTH_URL", "http://127.0.0.1:8546/health")
CACHE_SECONDS = 5.0


def check(url=LOCAL_HEALTH_URL, timeout=3.0):
    """Returns (healthy, reason) from the server's own /health route."""
    try:
        with urllib.request.urlopen(url, timeout=timeout) as response:
            body = json.loads(response.read(65536))
    except urllib.error.HTTPError as error:
        # 503 means the server stopped serving: signed out or refused by the account check.
        return False, "signed_out" if error.code == 503 else "error"
    except (urllib.error.URLError, OSError, ValueError):
        return False, "not_running"
    if not isinstance(body, dict) or body.get("ok") is not True:
        return False, "error"
    link = body.get("swarm_link")
    if not isinstance(link, dict) or link.get("state") != "connected":
        return False, "not_connected"
    return True, "ok"


class Handler(http.server.BaseHTTPRequestHandler):
    timeout = 5
    server_version = "swarm-demo-health"
    sys_version = ""

    def _answer(self, head_only):
        if self.path.split("?", 1)[0] != "/healthz":
            self.send_error(404)
            return
        healthy, reason = self.server.cached_check()
        body = json.dumps({"status": "ok" if healthy else "down", "reason": reason}).encode()
        self.send_response(200 if healthy else 503)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if not head_only:
            self.wfile.write(body)

    def do_GET(self):
        self._answer(False)

    def do_HEAD(self):
        self._answer(True)

    def log_message(self, *_args):
        pass


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, probe=check):
        super().__init__(address, Handler)
        self._probe = probe
        self._lock = threading.Lock()
        self._cached = (float("-inf"), (False, "not_running"))

    def cached_check(self):
        with self._lock:
            checked_at, answer = self._cached
            if time.monotonic() - checked_at > CACHE_SECONDS:
                answer = self._probe()
                self._cached = (time.monotonic(), answer)
            return answer


def main():
    port = int(os.environ.get("SWARM_DEMO_HEALTH_PORT", "80"))
    Server(("0.0.0.0", port)).serve_forever()


if __name__ == "__main__":
    sys.exit(main())

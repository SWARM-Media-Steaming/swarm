"""Deploys keep STUN online: image reuse, the rendered chart and the gap monitor."""
import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

import yaml

REPO = Path(__file__).resolve().parents[3]
SCRIPTS = REPO / "deploy/scripts"
NAME = "ghcr.io/example/swarm-stun-server"
RUNNING = f"{NAME}@sha256:{'a' * 64}"

# Stands in for the cluster and registry command line tools: prints the canned
# reply, or fails when there is none.
STUB = """#!/usr/bin/env python3
import os, pathlib, sys
reply = pathlib.Path(os.environ["STUB_DIR"], pathlib.Path(sys.argv[0]).name)
if not reply.exists():
    sys.exit(1)
print(reply.read_text())
"""


class ImageReuseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo, tools = Path(temp.name, "repo"), Path(temp.name, "tools")
        self.replies = Path(temp.name, "replies")
        tools.mkdir()
        self.replies.mkdir()
        for tool in ("kubectl", "docker"):
            (tools / tool).write_text(STUB)
            (tools / tool).chmod(0o755)
        # KUBECONFIG is emptied so no test can ever reach a real cluster.
        self.env = {**os.environ, "STUB_DIR": str(self.replies), "KUBECONFIG": os.devnull,
                    "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
        # The real Dockerfile and ignore file over a small stand-in tree.
        for path in ("deploy/stun-server/Dockerfile", ".dockerignore"):
            self.write(path, (REPO / path).read_text())
        for line in (REPO / "deploy/stun-server/Dockerfile").read_text().splitlines():
            words = line.split()
            if words[:1] == ["COPY"] and not words[1].startswith("--"):
                for source in words[1:-1]:
                    self.write(source + "src/lib.rs" if source.endswith("/") else source, "one")
        self.git("init", "-q")
        self.commit()

    def write(self, path, text):
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)

    def git(self, *args):
        subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                        "-c", "commit.gpgsign=false", *args], check=True, capture_output=True)

    def commit(self, path=None):
        if path:
            target = self.repo / path
            self.write(path, (target.read_text() if target.exists() else "") + "\n# changed\n")
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "change")

    def script(self, *args):
        result = subprocess.run([sys.executable, str(SCRIPTS / "stun-image.py"), *args], cwd=self.repo,
                                env=self.env, capture_output=True, text=True, check=True)
        return result.stdout.strip()

    def reply(self, tool, value):
        (self.replies / tool).write_text(json.dumps(value))

    def publish(self):
        """The image built from the current commit, deployed and rolled out."""
        self.reply("docker", {"config": {"Labels": {"tv.swarm-media.stun.inputs": self.script("hash")}}})
        self.reply("kubectl", deployment(RUNNING))

    def decide(self):
        """The workflow's two steps: read what runs, then keep it or not."""
        return self.script("reuse", "--image-name", NAME, "--running", self.script("running"))

    def test_changes_outside_the_image_inputs_keep_the_running_digest(self):
        self.publish()
        for path in ("deploy/landing/site/index.html", "deploy/stun-server/chart/values.yaml",
                     "apps/server/src/gui.rs", "clients/tv-android/App.kt", "apps/stun-server/tests/e2e.rs"):
            with self.subTest(path):
                self.commit(path)
                self.assertEqual(self.decide(), RUNNING)

    def test_changes_to_an_image_input_build_a_new_image(self):
        for path in ("apps/stun-server/src/lib.rs", "crates/swarm-core/src/lib.rs", "Cargo.lock",
                     "deploy/stun-server/Dockerfile", "apps/server/Cargo.toml"):
            with self.subTest(path):
                self.publish()
                self.commit(path)
                self.assertEqual(self.decide(), "")

    def test_a_change_from_a_failed_run_still_ships(self):
        self.publish()
        self.commit("apps/stun-server/src/lib.rs")  # its deploy fails
        self.commit("deploy/landing/site/index.html")
        self.assertEqual(self.decide(), "")

    def test_an_unknown_running_image_builds(self):
        cases = {
            "no cluster access": ("kubectl", None),
            "rollout not finished": ("kubectl", deployment(RUNNING, available=0)),
            "another repository": ("kubectl", deployment(RUNNING.replace("example", "other"))),
            "a tag, not a digest": ("kubectl", deployment(f"{NAME}:latest")),
            "registry unavailable": ("docker", None),
            "image without the label": ("docker", {"config": {"Labels": {}}}),
        }
        for name, (tool, value) in cases.items():
            with self.subTest(name):
                self.publish()
                if value is None:
                    (self.replies / tool).unlink()
                else:
                    self.reply(tool, value)
                self.assertEqual(self.decide(), "")


def deployment(image, available=1):
    return {
        "metadata": {"generation": 2},
        "spec": {"replicas": 1, "template": {"spec": {"containers": [{"name": "stun", "image": image}]}}},
        "status": {"observedGeneration": 2, "replicas": 1, "updatedReplicas": 1, "availableReplicas": available},
    }


@unittest.skipUnless(shutil.which("helm"), "helm is not installed")
class ChartTests(unittest.TestCase):
    def test_a_rollout_overlaps_two_pods_without_a_single_writer_volume(self):
        for platform in ("false", "true"):
            with self.subTest(platform=platform):
                output = subprocess.run(
                    ["helm", "template", "swarm-stun", str(REPO / "deploy/stun-server/chart"),
                     "--set", f"platform.enabled={platform}"],
                    check=True, capture_output=True, text=True,
                ).stdout
                documents = [item for item in yaml.safe_load_all(output) if item]
                spec = next(item for item in documents if item["kind"] == "Deployment")["spec"]
                self.assertEqual(spec["replicas"], 1)
                self.assertEqual(spec["strategy"]["type"], "RollingUpdate")
                self.assertEqual(spec["strategy"]["rollingUpdate"], {"maxUnavailable": 0, "maxSurge": 1})
                # The only persistent claim was ReadWriteOnce: none may remain.
                volumes = spec["template"]["spec"]["volumes"]
                self.assertEqual([v for v in volumes if "persistentVolumeClaim" in v], [])


# A cluster whose STUN pod may hold a certificate on its old volume. Records
# whether the Secret was created.
CLUSTER = """#!/usr/bin/env bash
case "$*" in
  *"get secret"*) echo "$SECRET" ;;
  *"get deployment"*) echo "$DEPLOYMENT" ;;
  *" find "*|*"sh -c"*) echo "$CERTIFICATE" ;;
  *" cat "*) echo pem ;;
  *"create secret tls"*) touch "$CREATED" ;;
esac
"""


@unittest.skipUnless(shutil.which("jq"), "jq is not installed")
class CertificateMoveTests(unittest.TestCase):
    def test_the_first_rolling_deploy_keeps_the_certificate(self):
        volume = json.dumps({"spec": {"template": {"spec": {"volumes": [{"persistentVolumeClaim": {}}]}}}})
        moved = json.dumps({"spec": {"template": {"spec": {"volumes": [{"secret": {}}]}}}})
        found = "/state/caddy/certificates/ca/host/host.crt"
        cases = (
            # label, existing secret, deployment, certificate on the volume, created, succeeds
            ("moves it", "", volume, found, True, True),
            ("already moved", "secret/swarm-stun-tls", volume, found, False, True),
            ("new installation", "", "", "", False, True),
            ("already rolling", "", moved, "", False, True),
            ("certificate missing", "", volume, "", False, False),
        )
        for name, secret, deployed, certificate, created, succeeds in cases:
            with self.subTest(name), tempfile.TemporaryDirectory() as temp:
                tool = Path(temp, "kubectl")
                tool.write_text(CLUSTER)
                tool.chmod(0o755)
                marker = Path(temp, "created")
                result = subprocess.run(
                    ["bash", str(REPO / "deploy/stun-server/scripts/keep-certificate.sh"), "stun.example.test"],
                    env={"PATH": f"{temp}{os.pathsep}{os.environ['PATH']}", "KUBECONFIG": os.devnull,
                         "SECRET": secret, "DEPLOYMENT": deployed, "CERTIFICATE": certificate,
                         "CREATED": str(marker)},
                    capture_output=True, text=True,
                )
                self.assertEqual(result.returncode == 0, succeeds, result.stdout + result.stderr)
                self.assertEqual(marker.exists(), created)


class AvailabilityMonitorTests(unittest.TestCase):
    def test_reports_the_longest_outage_and_fails_over_the_limit(self):
        failing, blips, demo_on = set(), set(), threading.Event()

        class Service(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                failed = self.path in failing or self.path in blips
                blips.discard(self.path)
                self.send_response(503 if failed else 200)
                self.end_headers()
                available = json.dumps({"available": demo_on.is_set()}).encode()
                self.wfile.write(b"ok" if self.path == "/health" else available)

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Service)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        script = str(SCRIPTS / "watch-availability.py")
        health, demo = "/health", "/api/v1/demo"
        both = {health, demo}
        cases = (
            # label, paths whose first answer fails, paths down beforehand,
            # what breaks during the rollout, recovers, report exit code
            ("no outage", (), (), (), True, 0),
            ("long outage", (), (), both, True, 1),
            ("never recovers", (), (), both, False, 1),
            ("one failed health answer first", {health}, (), both, True, 1),
            ("one failed demo answer first, then the demo is off", {demo}, (), "demo off", True, 1),
            ("demo already down, health breaks", (), {demo}, {health}, True, 1),
            ("everything already down", (), both, (), True, 0),
        )
        for name, first, before, outage, recovers, code in cases:
            with self.subTest(name), tempfile.TemporaryDirectory() as state:
                demo_on.set()
                failing.clear()
                failing.update(before)
                blips.clear()
                blips.update(first)
                watcher = subprocess.Popen(
                    [sys.executable, script, "watch", state, "--demo", "--interval", "0.1", "--settle", "1",
                     "--base-url", f"http://127.0.0.1:{server.server_port}"])
                self.addCleanup(watcher.kill)
                deadline = time.monotonic() + 10
                while not Path(state, "ready").exists():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
                if outage:
                    if outage == "demo off":
                        demo_on.clear()
                    else:
                        failing.update(outage)
                    time.sleep(1.5)
                    if recovers:
                        demo_on.set()
                        failing.clear()
                        time.sleep(0.5)
                summary = Path(state, "summary")
                report = subprocess.run([sys.executable, script, "report", state, "--limit", "1"],
                                        env={**os.environ, "GITHUB_STEP_SUMMARY": str(summary)},
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(report.returncode, code, report.stdout)
                self.assertEqual("Longest gap" in summary.read_text(), before != both)
                watcher.wait(timeout=10)


if __name__ == "__main__":
    unittest.main()

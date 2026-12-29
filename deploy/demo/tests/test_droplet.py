"""Tests for the scripts that run on the demo droplet: the content sync, the
health answer, and the cloud-init that wires them together.
"""
import hashlib
import http.server
import io
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(HERE.parent / "droplet"))

import health  # noqa: E402
import sync_content  # noqa: E402

BASE = "https://bucket.nyc3.digitaloceanspaces.com/demo-media"


def sha(data):
    return hashlib.sha256(data).hexdigest()


class FakeBucketOverHttps:
    """Serves a manifest and files in place of the public Spaces endpoint."""

    def __init__(self, files):
        self.files = dict(files)  # path -> bytes
        self.requests = []
        self.corrupt = set()
        self.manifest_override = None
        self.offline = False

    def manifest(self):
        listing = [{"path": p, "size": len(d), "sha256": sha(d)} for p, d in sorted(self.files.items())]
        return json.dumps({"version": 1, "files": listing}).encode()

    def opener(self, url):
        self.requests.append(url)
        if self.offline:
            raise urllib.error.URLError("offline")
        if url == f"{BASE}/manifest.json":
            body = self.manifest_override if self.manifest_override is not None else self.manifest()
        else:
            path = urllib.parse.unquote(url[len(BASE) + 1:])
            body = self.files[path]
            if path in self.corrupt:
                body = body[:-1] + b"?"
        return io.BytesIO(body)


class SyncTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.library = os.path.join(self.temp.name, "library")
        self.scratch = os.path.join(self.temp.name, "tmp")
        self.bucket = FakeBucketOverHttps(
            {
                "Movies/Movie (2010)/Movie (2010).mp4": b"movie",
                "Music/Artist/Album/01 - A.mp3": b"track",
                "Music/Artist/Album/images/album-cover.jpg": b"cover",
                "CREDITS.txt": b"credits",
            }
        )
        patcher = mock.patch.object(sync_content, "_open", self.bucket.opener)
        patcher.start()
        self.addCleanup(patcher.stop)

    def sync(self):
        return sync_content.sync(BASE, self.library, self.scratch, log=lambda _line: None)

    def tree(self):
        found = {}
        for folder, _dirs, names in os.walk(self.library):
            for name in names:
                full = os.path.join(folder, name)
                found[os.path.relpath(full, self.library).replace(os.sep, "/")] = Path(full).read_bytes()
        return found

    def test_fills_an_empty_library_then_does_nothing_when_nothing_changed(self):
        downloaded, removed = self.sync()
        self.assertEqual(self.tree(), self.bucket.files)
        self.assertEqual((len(downloaded), removed), (4, []))

        self.bucket.requests.clear()
        downloaded, removed = self.sync()
        self.assertEqual((downloaded, removed), ([], []))
        self.assertEqual(self.bucket.requests, [f"{BASE}/manifest.json"])

    def test_a_changed_file_is_fetched_again_and_a_new_title_is_added(self):
        self.sync()
        self.bucket.files["Music/Artist/Album/01 - A.mp3"] = b"remastered"
        self.bucket.files["Music/Artist/Album/02 - B.mp3"] = b"new"

        downloaded, _ = self.sync()

        self.assertEqual(sorted(downloaded), ["Music/Artist/Album/01 - A.mp3", "Music/Artist/Album/02 - B.mp3"])
        self.assertEqual(self.tree(), self.bucket.files)

    def test_files_the_manifest_no_longer_lists_are_deleted_with_their_empty_folders(self):
        self.sync()
        del self.bucket.files["Music/Artist/Album/01 - A.mp3"]
        del self.bucket.files["Music/Artist/Album/images/album-cover.jpg"]
        stray = Path(self.library, "Movies", "stray.mkv")
        stray.write_bytes(b"left over")

        _, removed = self.sync()

        self.assertEqual(sorted(removed), ["Movies/stray.mkv", "Music/Artist/Album/01 - A.mp3", "Music/Artist/Album/images/album-cover.jpg"])
        self.assertEqual(self.tree(), self.bucket.files)
        self.assertFalse(Path(self.library, "Music").exists())

    def test_a_download_that_fails_verification_never_reaches_the_library(self):
        self.sync()
        self.bucket.files["CREDITS.txt"] = b"new credits"
        self.bucket.corrupt.add("CREDITS.txt")

        with self.assertRaises(sync_content.SyncError):
            self.sync()

        self.assertEqual(Path(self.library, "CREDITS.txt").read_bytes(), b"credits")
        self.assertEqual(os.listdir(self.scratch), [])

    def test_a_bad_or_missing_manifest_changes_and_deletes_nothing(self):
        self.sync()
        before = self.tree()
        bad_manifests = {
            "offline": None,
            "not json": b"<html>",
            "empty list": b'{"version": 1, "files": []}',
            "wrong version": b'{"version": 2, "files": [{"path": "a.mp4", "size": 1, "sha256": "' + b"0" * 64 + b'"}]}',
        }
        for name, manifest in bad_manifests.items():
            with self.subTest(name):
                self.bucket.offline = manifest is None
                self.bucket.manifest_override = manifest
                with self.assertRaises(sync_content.SyncError):
                    self.sync()
                self.assertEqual(self.tree(), before)

    def test_manifest_paths_that_could_leave_the_library_are_rejected(self):
        self.sync()
        before = self.tree()
        for path in ("../escape.mp4", "/etc/cron.d/x.txt", "a/../../b.mp4", "a//b.mp4", "a\\b.mp4", "run.sh", "x/./y.mp4"):
            with self.subTest(path):
                self.bucket.manifest_override = json.dumps(
                    {"version": 1, "files": [{"path": path, "size": 1, "sha256": "0" * 64}]}
                ).encode()
                with self.assertRaises(sync_content.SyncError):
                    self.sync()
                self.assertEqual(self.tree(), before)
        self.assertFalse(Path(self.temp.name, "escape.mp4").exists())

    def test_a_symlink_in_the_library_is_replaced_not_followed(self):
        os.makedirs(self.library)
        outside = Path(self.temp.name, "outside.txt")
        outside.write_text("keep me")
        os.symlink(outside, os.path.join(self.library, "CREDITS.txt"))

        self.sync()

        self.assertEqual(outside.read_text(), "keep me")
        self.assertFalse(os.path.islink(os.path.join(self.library, "CREDITS.txt")))
        self.assertEqual(Path(self.library, "CREDITS.txt").read_bytes(), b"credits")


class HealthTests(unittest.TestCase):
    def serve(self, status, body):
        class Answer(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_args):
                pass

        server = http.server.HTTPServer(("127.0.0.1", 0), Answer)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_port}/health"

    def test_the_server_is_healthy_only_when_it_is_serving_and_connected_to_swarm(self):
        connected = json.dumps({"ok": True, "swarm_link": {"state": "connected"}}).encode()
        cases = [
            ("serving and connected", 200, connected, (True, "ok")),
            ("signed out or sign-in rejected", 503, b"", (False, "signed_out")),
            ("link to SWARM is down", 200, json.dumps({"ok": True, "swarm_link": {"state": "unreachable"}}).encode(), (False, "not_connected")),
            ("never signed in", 200, json.dumps({"ok": True, "swarm_link": {"state": "not_linked"}}).encode(), (False, "not_connected")),
            ("unexpected answer", 200, b'{"ok": false}', (False, "error")),
            ("garbage", 200, b"<html>", (False, "not_running")),
        ]
        for name, status, body, expected in cases:
            with self.subTest(name):
                self.assertEqual(health.check(self.serve(status, body)), expected)

    def test_a_stopped_server_is_down(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        self.assertEqual(health.check(f"http://127.0.0.1:{port}/health", timeout=1), (False, "not_running"))

    def test_the_public_endpoint_answers_200_or_503_and_nothing_else(self):
        answers = iter([(True, "ok"), (False, "signed_out")])
        server = health.Server(("127.0.0.1", 0), probe=lambda: next(answers))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        root = f"http://127.0.0.1:{server.server_port}"

        with urllib.request.urlopen(root + "/healthz") as response:
            self.assertEqual((response.status, json.load(response)), (200, {"status": "ok", "reason": "ok"}))

        server._cached = (float("-inf"), (False, "x"))  # let the cache expire
        with self.assertRaises(urllib.error.HTTPError) as caught:
            urllib.request.urlopen(root + "/healthz")
        self.assertEqual(caught.exception.code, 503)
        self.assertEqual(json.load(caught.exception), {"status": "down", "reason": "signed_out"})

        with self.assertRaises(urllib.error.HTTPError) as caught:
            urllib.request.urlopen(root + "/")
        self.assertEqual(caught.exception.code, 404)


def render_cloud_init(**values):
    """Renders demo-cloud-init.yaml.tftpl for the few constructs it uses."""
    text = (REPO / "deploy/terraform/digitalocean/demo-cloud-init.yaml.tftpl").read_text()
    text = re.sub(
        r'%\{ if (\w+) (!=|==) "" ~\}\n(.*?)%\{ endif ~\}\n',
        lambda match: match.group(3) if (values.get(match.group(1), "") != "") == (match.group(2) == "!=") else "",
        text,
        flags=re.S,
    )
    text = re.sub(r"\$\{jsonencode\((\w+)\)\}", lambda m: json.dumps(values[m.group(1)]), text)
    return re.sub(r"\$\{(\w+)\}", lambda m: values[m.group(1)], text)


@unittest.skipUnless(shutil.which("terraform"), "needs terraform")
class DemoDnsZoneTests(unittest.TestCase):
    """The demo name is delegated by hand to nameservers every DigitalOcean
    customer shares, so a deploy that deletes its zone lets anyone claim it."""

    SCENARIO = """
mock_provider "kubernetes" {
  mock_data "kubernetes_service_v1" {
    defaults = { status = [{ load_balancer = [{ ingress = [{ ip = "203.0.113.8", hostname = "" }] }] }] }
  }
}
mock_provider "digitalocean" {
  mock_resource "digitalocean_droplet" {
    defaults = { id = "4242", ipv4_address = "203.0.113.9" }
  }
}
variables {
  kubeconfig_path    = "/nonexistent"
  digitalocean_token = "not-a-token"
  demo_spaces_bucket = "swarm-media"
  demo_spaces_region = "nyc3"
  demo_hostname      = "demo.example.com"
}
run "named" {}
run "cleared" {
  command = plan
  variables { demo_hostname = "" }
}
run "renamed" {
  command = plan
  variables { demo_hostname = "tv.example.com" }
}
"""

    def test_clearing_or_changing_the_demo_name_leaves_the_delegated_zone_alone(self):
        root = REPO / "deploy/terraform/digitalocean"
        with tempfile.TemporaryDirectory() as tmp:
            module = Path(tmp, "deploy/terraform/digitalocean")
            module.mkdir(parents=True)
            for source in (*root.glob("*.tf"), *root.glob("*.tftpl"), root / ".terraform.lock.hcl"):
                shutil.copy(source, module)
            for shared in ("deploy/demo", "apps"):
                os.symlink(REPO / shared, Path(tmp, shared))
            (module / "zone.tftest.hcl").write_text(self.SCENARIO)
            # Providers open a socket in TMPDIR, whose path must be short.
            env = dict(os.environ, CHECKPOINT_DISABLE="1", TMPDIR=".")

            def terraform(*args):
                return subprocess.run(["terraform", *args], cwd=module, env=env, capture_output=True, text=True)

            init = ("init", "-backend=false", "-input=false", "-no-color")
            # Reuse the providers an earlier init downloaded, if it is there.
            if terraform(*init, f"-plugin-dir={root / '.terraform/providers'}").returncode:
                result = terraform(*init)
                self.assertEqual(result.returncode, 0, result.stderr)
            result = terraform("test", "-json", "-verbose")
        # Not the exit code: the cleanup afterwards always fails, because the
        # STUN volume in the same root refuses to be destroyed.
        events = [json.loads(line) for line in result.stdout.splitlines()]
        plans = {event["@testrun"]: event["test_plan"] for event in events if "test_plan" in event}
        for change in ("cleared", "renamed"):
            with self.subTest(change=change):
                self.assertIn(change, plans, result.stderr or result.stdout[-4000:])
                # Mocked providers report a forced replacement as an update, so
                # any change to the zone counts.
                changed = {
                    item["type"]
                    for item in plans[change]["resource_changes"]
                    if item["change"]["actions"] not in (["no-op"], ["read"])
                }
                self.assertIn("digitalocean_record", changed)
                self.assertNotIn("digitalocean_domain", changed)


class CloudInitTests(unittest.TestCase):
    VALUES = {
        "content_url": BASE,
        "release_repo": "SWARM-Media-Steaming/swarm",
        "updater_pubkey_b64": "QUJD",
        "ssh_public_key": "",
        "sync_script": "eA==",
        "health_script": "eA==",
        "install_script": "eA==",
        "run_script": "eA==",
        "bootstrap_script": "eA==",
        "settings_seed": "eA==",
        "demo_hostname": "",
    }

    def setUp(self):
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML is not installed")
        self.text = render_cloud_init(**self.VALUES)
        config = yaml.safe_load(self.text)
        self.config = config
        self.files = {item["path"]: item for item in config["write_files"]}

    def unit(self, name):
        sections, current = {}, None
        for line in self.files[f"/etc/systemd/system/{name}"]["content"].splitlines():
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("["):
                current = sections.setdefault(line.strip("[]"), {})
            else:
                key, _, value = line.partition("=")
                current.setdefault(key, []).append(value)
        return sections

    def test_the_server_runs_in_demo_mode_restarts_itself_and_starts_at_boot(self):
        unit = self.unit("swarm-demo-server.service")
        self.assertIn("SWARM_DEMO_MODE=1", unit["Service"]["Environment"])
        self.assertEqual(unit["Service"]["Restart"], ["always"])
        self.assertEqual(unit["Install"]["WantedBy"], ["multi-user.target"])
        self.assertIn("SWARM_PEER_BIND=0.0.0.0:443", unit["Service"]["Environment"])
        self.assertEqual(unit["Service"]["User"], ["swarm"])
        # The program is started under xvfb-run by the run script.
        self.assertEqual(unit["Service"]["ExecStart"], ["/usr/local/sbin/swarm-demo-run"])

    def test_https_for_roku_exists_only_with_a_name_and_forwards_only_to_the_demo_listener(self):
        import yaml

        self.assertNotIn("reverse_proxy", self.files["/etc/swarm-demo/Caddyfile"]["content"])
        self.assertNotIn("SWARM_DEMO_PUBLIC_URL", self.text)

        named = yaml.safe_load(render_cloud_init(**dict(self.VALUES, demo_hostname="demo.example.com")))
        self.files = {item["path"]: item for item in named["write_files"]}
        server = self.unit("swarm-demo-server.service")["Service"]["Environment"]
        self.assertIn("SWARM_DEMO_PUBLIC_URL=https://demo.example.com", server)
        # The LAN listeners, which have pairing, stay on this machine.
        self.assertIn("SWARM_HTTP_MEDIA_BIND=127.0.0.1:8546", server)
        proxy = self.files["/etc/swarm-demo/Caddyfile"]["content"]
        self.assertEqual(re.findall(r"reverse_proxy (\S+)", proxy), ["127.0.0.1:8548"])
        # UDP 443 is QUIC's, so no HTTP/3; port 80 is the health answer's.
        for setting in ("demo.example.com {", "protocols h1 h2", "auto_https disable_redirects", "disable_http_challenge"):
            self.assertIn(setting, proxy)
        self.assertEqual(self.unit("swarm-demo-https.service")["Service"]["Restart"], ["always"])

    def test_content_sync_runs_at_boot_then_hourly_with_no_credentials(self):
        timer = self.unit("swarm-demo-content-sync.timer")
        self.assertEqual(timer["Timer"]["OnBootSec"], ["30s"])
        self.assertEqual(timer["Timer"]["OnUnitActiveSec"], ["1h"])
        service = self.unit("swarm-demo-content-sync.service")
        self.assertIn(f"SWARM_DEMO_CONTENT_URL={BASE}", service["Service"]["Environment"])

    def test_the_droplet_is_given_no_spaces_keys(self):
        for needle in ("ACCESS_KEY", "SECRET", "TF_STATE", "AWS_", "DIGITALOCEAN_TOKEN", "digitalocean_token"):
            self.assertNotIn(needle, self.text)

    def test_security_updates_install_themselves_and_ssh_is_key_only(self):
        unattended = self.files["/etc/apt/apt.conf.d/52swarm-demo-unattended"]["content"]
        self.assertIn('APT::Periodic::Unattended-Upgrade "1";', unattended)
        self.assertIn("PasswordAuthentication no", self.files["/etc/ssh/sshd_config.d/10-swarm-demo.conf"]["content"])
        self.assertIn("unattended-upgrades", self.config["packages"])
        self.assertIn("xvfb", self.config["packages"])

    def test_the_stable_release_is_installed_at_boot_and_checked_daily(self):
        update = self.unit("swarm-demo-update.service")
        self.assertIn("SWARM_DEMO_RELEASE_REPO=SWARM-Media-Steaming/swarm", update["Service"]["Environment"])
        self.assertEqual(self.unit("swarm-demo-update.timer")["Timer"]["Persistent"], ["true"])
        self.assertEqual(self.config["runcmd"], [["/usr/local/sbin/swarm-demo-bootstrap"]])

    def test_an_administrator_account_exists_only_when_a_key_is_given(self):
        self.assertNotIn("users", self.config)
        import yaml

        key = 'ssh-ed25519 AAAA "quoted" comment'
        with_key = yaml.safe_load(render_cloud_init(**dict(self.VALUES, ssh_public_key=key)))
        admin = [user for user in with_key["users"] if isinstance(user, dict)][0]
        self.assertEqual(admin["ssh_authorized_keys"], [key])
        self.assertTrue(admin["lock_passwd"])

    def test_the_sign_in_link_is_saved_because_the_droplet_has_no_browser(self):
        opener = self.files["/usr/local/bin/xdg-open"]
        self.assertEqual(opener["permissions"], "0755")
        self.assertIn("/var/lib/swarm-demo/last-link", opener["content"])


class ServerSetupTests(unittest.TestCase):
    def test_the_installer_starts_the_server_not_another_tool_in_the_package(self):
        script = (HERE.parent / "droplet/install_server.sh").read_text()
        pick = re.search(r'^binary="\$\(dpkg -L "\$package" \| (.+)\)"$', script, flags=re.M).group(1)
        listing = "/usr\n/usr/bin\n/usr/bin/swarm-backup\n/usr/bin/fix-movies-layout\n/usr/bin/swarm-server-app\n"
        picked = subprocess.run(["bash", "-c", pick], input=listing, capture_output=True, text=True, check=True)
        self.assertEqual(picked.stdout.strip(), "/usr/bin/swarm-server-app")
        cargo = (REPO / "apps/server/Cargo.toml").read_text()
        self.assertRegex(cargo, r'name = "swarm-server-app"\npath = "src/gui.rs"')

    def test_the_servers_own_account_cannot_reach_the_update_lock(self):
        # Holding it would stop every later update, so a compromised server
        # could keep itself out of date.
        script = (HERE.parent / "droplet/install_server.sh").read_text()
        locking = re.search(r"^install -d .+?^exec 9>.+?$", script, flags=re.M | re.S).group(0)
        with tempfile.TemporaryDirectory() as temp:
            subprocess.run(["bash", "-euc", f'state_dir="$1/state"\n{locking}', "lock", temp], check=True)
            locks = [path for path in Path(temp).rglob("*") if path.is_file()]
            self.assertEqual([path.parent.stat().st_mode & 0o777 for path in locks], [0o700])

    def test_demo_music_is_scanned(self):
        seed = json.loads((HERE.parent / "droplet/settings.seed.json").read_text())
        self.assertIs(seed["scan_music_tracks"], True)
        # Without this key the server applies its home-upload limiter, which
        # paces every stream and made playback stall.
        self.assertIs(seed["streaming_upload_budget_enabled"], False)



if __name__ == "__main__":
    unittest.main()

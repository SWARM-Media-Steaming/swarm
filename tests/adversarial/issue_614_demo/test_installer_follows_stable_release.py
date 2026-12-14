"""Issue #614: "cloud-init installs the Linux build of SWARM Server from the
latest stable GitHub release" and "Its built-in auto-update is set to the
**stable** channel so the demo server never falls behind the TV app."

The demo droplet's installer (deploy/demo/droplet/install_server.sh) reads the
release's latest.json. That file is written by the real release step
(scripts/ci/prepare-media-server-release.mjs). This suite builds a latest.json
with that real script from a fake draft release, then runs the installer's own
manifest reader (the Python program embedded in install_server.sh) on it. It
also checks that the droplet reads the same stable manifest address as the
desktop app's updater, for the repository Terraform passes to the droplet.

No network, no root. Needs python3 and node.
Run: python3 -B tests/adversarial/issue_614_demo/test_installer_follows_stable_release.py
"""
import base64
import json
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
INSTALLER = REPO / "deploy" / "demo" / "droplet" / "install_server.sh"
RELEASE_SCRIPT = REPO / "scripts" / "ci" / "prepare-media-server-release.mjs"
DEMO_TF = REPO / "deploy" / "terraform" / "digitalocean" / "demo.tf"
TEMPLATE = REPO / "deploy" / "terraform" / "digitalocean" / "demo-cloud-init.yaml.tftpl"
TAURI_CONF = REPO / "apps" / "server" / "tauri.conf.json"

# Every installer the release step requires, as GitHub names the assets of
# the "SWARM Server" product (spaces become dots).
SUFFIXES = (
    "_aarch64.dmg", "_x64.dmg", "_aarch64.app.tar.gz", "_x64.app.tar.gz", "_amd64.AppImage",
    "_amd64.deb", ".x86_64.rpm", "_x64_en-US.msi", "_x64-setup.exe",
)  # fmt: skip
SIGNED = SUFFIXES[2:]


def release_repo():
    match = re.search(r'variable "demo_release_repo"\s*\{[^}]*default\s*=\s*"([^"]+)"', DEMO_TF.read_text())
    assert match, "demo.tf must give demo_release_repo a default"
    return match.group(1)


def installer_manifest_reader():
    match = re.search(r"<<'PY'\n(.*?)\nPY\n", INSTALLER.read_text(), re.S)
    assert match, "install_server.sh no longer embeds its manifest reader"
    return match.group(1)


def fake_signature(name):
    # Tauri's .sig files hold one line: base64 of a minisign signature.
    text = f"untrusted comment: signature from tauri secret key\nRUQ{name}\ntrusted comment: {name}\nAAAA\n"
    return base64.b64encode(text.encode()).decode()


class InstallerFollowsTheStableRelease(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if shutil.which("node") is None:
            raise RuntimeError("node must be installed to run this suite")
        cls.repo = release_repo()

    def published_manifest(self, directory, version):
        """latest.json exactly as the release workflow writes it."""
        tag = f"server-v{version}"
        assets, signatures = [], {}
        for index, suffix in enumerate(SUFFIXES):
            name = f"SWARM.Server_{version}{suffix}"
            url = f"https://github.com/{self.repo}/releases/download/untagged-0f1e2d3c/{name}"
            assets.append({"name": name, "state": "uploaded", "size": 1000 + index, "browser_download_url": url})
            if suffix in SIGNED:
                signatures[name] = fake_signature(name)
                assets.append({"name": name + ".sig", "state": "uploaded", "size": 64, "browser_download_url": url + ".sig"})
                (directory / f"{name}.sig").write_text(signatures[name] + "\n")
        release = {"draft": True, "tag_name": tag, "body": "notes", "assets": assets}
        (directory / "release.json").write_text(json.dumps(release))
        subprocess.run(["node", str(RELEASE_SCRIPT), str(directory), version], check=True, capture_output=True, text=True)
        deb = f"SWARM.Server_{version}_amd64.deb"
        return directory / "latest.json", deb, signatures[deb]

    def read_with_installer(self, manifest):
        return subprocess.run(
            [sys.executable, "-I", "-", str(manifest), self.repo],
            input=installer_manifest_reader(),
            capture_output=True,
            text=True,
        )

    def test_the_installer_picks_the_linux_deb_of_a_stable_release(self):
        with tempfile.TemporaryDirectory() as raw:
            manifest, deb, signature = self.published_manifest(Path(raw), "0.4.2")
            result = self.read_with_installer(manifest)
        self.assertEqual(result.returncode, 0, result.stderr)
        version, url, sig = result.stdout.split()
        self.assertEqual(version, "0.4.2")
        self.assertEqual(url, f"https://github.com/{self.repo}/releases/download/server-v0.4.2/{deb}")
        self.assertEqual(sig, signature)

    def test_the_installer_refuses_a_beta_release(self):
        with tempfile.TemporaryDirectory() as raw:
            manifest, _, _ = self.published_manifest(Path(raw), "0.5.0-beta.17")
            result = self.read_with_installer(manifest)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout.strip(), "")
        self.assertIn("not a stable version", result.stderr)

    def test_the_droplet_reads_the_same_stable_manifest_as_the_desktop_updater(self):
        installer = INSTALLER.read_text()
        match = re.search(r'"(https://github\.com/\$\{repo\}/releases/latest/download/latest\.json)"', installer)
        self.assertIsNotNone(match, "install_server.sh must read the latest (stable) release manifest")
        droplet_url = match.group(1).replace("${repo}", self.repo)
        endpoints = json.loads(TAURI_CONF.read_text())["plugins"]["updater"]["endpoints"]
        self.assertIn(droplet_url, endpoints)
        # The repository reaches the installer through Terraform and the update unit.
        self.assertRegex(DEMO_TF.read_text(), r"release_repo\s*=\s*var\.demo_release_repo")
        self.assertIn("Environment=SWARM_DEMO_RELEASE_REPO=${release_repo}", TEMPLATE.read_text())
        self.assertIn('repo="${SWARM_DEMO_RELEASE_REPO:?', installer)


if __name__ == "__main__":
    unittest.main()

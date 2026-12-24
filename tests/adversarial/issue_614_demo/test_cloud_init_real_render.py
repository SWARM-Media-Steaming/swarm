"""Issue #614: "Rebuilding the droplet is one `terraform apply` with no manual
steps except the one-time sign-in below." and "cloud-init installs the Linux
build of SWARM Server from the latest stable GitHub release, plus Xvfb, the
`systemd` services, and unattended OS security updates."

Renders the droplet's user data with real Terraform: the `variable` and
`locals` blocks and the exact `templatefile(...)` call from
deploy/terraform/digitalocean/demo.tf are evaluated with `terraform console`
in a scratch copy of the folder layout (no providers, no state, no network).
The result is decoded with Terraform's own yamldecode and checked as a whole:
every script and unit the first boot runs is delivered, the delivered scripts
are the repository's, the droplet reads the address the publisher writes to,
nothing secret is included, and the user data fits DigitalOcean's 64 KiB
limit, so the apply that creates the droplet cannot be refused for its size.

Needs python3 and terraform.
Run: python3 -B tests/adversarial/issue_614_demo/test_cloud_init_real_render.py
"""
import base64
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
sys.path.insert(0, str(REPO / "deploy" / "demo"))

import publish_content as pc  # noqa: E402

TERRAFORM_DIR = REPO / "deploy" / "terraform" / "digitalocean"
DROPLET_DIR = REPO / "deploy" / "demo" / "droplet"
BUCKET, REGION = "swarm-media", "nyc3"
USER_DATA_LIMIT = 64 * 1024  # DigitalOcean refuses larger droplet user data.
SSH_KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGq7cJx0nM8m3qYQ8b0m2l7z8V2x1b0yZ1n3F6tA9pQe operator@example"


def balanced(text, start, opening, closing):
    """Text from the opening bracket at `start` to its matching close."""
    assert text[start] == opening
    depth = 0
    for index in range(start, len(text)):
        depth += {opening: 1, closing: -1}.get(text[index], 0)
        if depth == 0:
            return text[start:index + 1]
    raise AssertionError("unbalanced block in demo.tf")


def demo_tf_parts():
    text = (TERRAFORM_DIR / "demo.tf").read_text()
    blocks = []
    for match in re.finditer(r'^(variable\s+"[^"]+"|locals)\s*\{', text, re.M):
        blocks.append(match.group(1) + " " + balanced(text, match.end() - 1, "{", "}"))
    call = re.search(r"user_data\s*=\s*templatefile\(", text)
    assert call, "demo.tf no longer renders user_data with templatefile()"
    expression = "templatefile" + balanced(text, call.end() - 1, "(", ")")
    return "\n\n".join(blocks) + "\n", expression


def unit_lines(content):
    found = {}
    for line in content.splitlines():
        key, sep, value = line.strip().partition("=")
        if sep and not line.strip().startswith(("#", "[")):
            found.setdefault(key, []).append(value)
    return found


class CloudInitRenderedByTerraform(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if shutil.which("terraform") is None:
            raise RuntimeError("terraform must be installed to run this suite")
        cls.scratch = tempfile.TemporaryDirectory()
        root = Path(cls.scratch.name)
        module = root / "deploy" / "terraform" / "digitalocean"
        module.mkdir(parents=True)
        (root / "apps" / "server").mkdir(parents=True)
        os.symlink(REPO / "deploy" / "demo", root / "deploy" / "demo")
        os.symlink(REPO / "apps" / "server" / "tauri.conf.json", root / "apps" / "server" / "tauri.conf.json")
        for template in TERRAFORM_DIR.glob("*.tftpl"):
            os.symlink(template, module / template.name)
        blocks, expression = demo_tf_parts()
        (module / "demo_render.tf").write_text(blocks + f"locals {{\n  zz_user_data = {expression}\n}}\n")
        cls.module, cls.data_dir = module, root / ".terraform-data"
        cls.plain = cls.render(ssh_key="")
        cls.with_ssh = cls.render(ssh_key=SSH_KEY)

    @classmethod
    def tearDownClass(cls):
        cls.scratch.cleanup()

    @classmethod
    def render(cls, ssh_key):
        expression = "base64encode(jsonencode({ text = local.zz_user_data, doc = yamldecode(local.zz_user_data) }))\n"
        result = subprocess.run(
            [
                "terraform", "console",
                f"-var=demo_spaces_bucket={BUCKET}", f"-var=demo_spaces_region={REGION}",
                f"-var=demo_admin_ssh_public_key={ssh_key}",
            ],
            input=expression,
            capture_output=True,
            text=True,
            cwd=cls.module,
            env=dict(os.environ, TF_DATA_DIR=str(cls.data_dir), CHECKPOINT_DISABLE="1", TF_IN_AUTOMATION="1"),
        )  # fmt: skip
        if result.returncode != 0:
            raise AssertionError(f"terraform could not render the droplet's user data:\n{result.stderr}")
        rendered = json.loads(base64.b64decode(json.loads(result.stdout.strip().splitlines()[-1])))
        files = {item["path"]: item for item in rendered["doc"]["write_files"]}
        return rendered["text"], rendered["doc"], files

    def decoded(self, files, path):
        item = files[path]
        self.assertEqual(item.get("encoding"), "b64", path)
        return base64.b64decode(item["content"])

    def test_the_user_data_is_cloud_config_that_fits_the_droplet_limit(self):
        for name, (text, doc, _files) in (("without SSH", self.plain), ("with an SSH key", self.with_ssh)):
            with self.subTest(name):
                self.assertTrue(text.startswith("#cloud-config\n"))
                self.assertLessEqual(len(text.encode()), USER_DATA_LIMIT, f"{len(text.encode())} bytes")
                self.assertEqual(doc["runcmd"], [["/usr/local/sbin/swarm-demo-bootstrap"]])
        self.assertNotIn("users", self.plain[1])
        admins = [user for user in self.with_ssh[1]["users"] if isinstance(user, dict)]
        self.assertEqual([user["ssh_authorized_keys"] for user in admins], [[SSH_KEY]])

    def test_every_delivered_script_is_the_repository_copy(self):
        _text, _doc, files = self.plain
        repository_files = {
            path.name: path.read_bytes() for path in DROPLET_DIR.iterdir() if path.is_file()
        }
        delivered = {self.decoded(files, path) for path, item in files.items() if item.get("encoding") == "b64"}
        for name, body in repository_files.items():
            self.assertIn(body, delivered, f"deploy/demo/droplet/{name} is not delivered unchanged")
        pubkey = json.loads((REPO / "apps" / "server" / "tauri.conf.json").read_text())["plugins"]["updater"]["pubkey"]
        self.assertEqual(self.decoded(files, "/etc/swarm-demo/updater.pub"), base64.b64decode(pubkey))

    def test_every_program_the_first_boot_starts_is_delivered(self):
        _text, doc, files = self.plain
        units = {Path(path).name: item for path, item in files.items() if path.startswith("/etc/systemd/system/")}
        system_programs = ("/usr/bin/python3", "/usr/bin/x11vnc", "/usr/bin/caddy")  # installed from packages
        for name, item in units.items():
            for command in unit_lines(item["content"]).get("ExecStart", []):
                words = command.split()
                program = words[0]
                if program == "/usr/bin/python3":
                    program = next(word for word in words[1:] if word.endswith(".py"))
                elif program in system_programs:
                    continue
                self.assertTrue(program in files, f"{name} starts {program}, which cloud-init never writes")
                if program.startswith("/usr/local/sbin/"):
                    self.assertEqual(files[program]["permissions"], "0755", program)
        self.assertEqual(files[doc["runcmd"][0][0]]["permissions"], "0755")
        # The units the first boot and the installer start or enable all exist.
        scripts = (self.decoded(files, "/usr/local/sbin/swarm-demo-bootstrap") + self.decoded(files, "/usr/local/sbin/swarm-demo-install")).decode()
        for unit in sorted(set(re.findall(r"\b(swarm-demo-[a-z-]+\.(?:service|timer))\b", scripts))):
            self.assertTrue(unit in units, f"a first-boot script starts {unit}, which cloud-init never writes")
        for path in sorted(set(re.findall(r"(/etc/swarm-demo/[\w.-]+)", scripts))):
            if path not in ("/etc/swarm-demo/server-binary",):  # written by the installer itself
                self.assertTrue(path in files, f"a first-boot script reads {path}, which cloud-init never writes")
        server = unit_lines(units["swarm-demo-server.service"]["content"])
        self.assertIn("SWARM_DEMO_MODE=1", server["Environment"])
        self.assertEqual(server["Restart"], ["always"])
        self.assertIn("xvfb", doc["packages"])
        self.assertIn("unattended-upgrades", doc["packages"])

    def test_the_droplet_reads_where_the_publisher_writes_with_no_keys(self):
        text, _doc, files = self.plain
        sync = unit_lines(files["/etc/systemd/system/swarm-demo-content-sync.service"]["content"])
        expected = f"{pc.public_base_url(BUCKET, REGION)}/{pc.PREFIX.rstrip('/')}"
        self.assertIn(f"SWARM_DEMO_CONTENT_URL={expected}", sync["Environment"])
        everything = text + "".join(
            self.decoded(files, path).decode() for path, item in files.items() if item.get("encoding") == "b64"
        )
        for needle in ("TF_STATE", "ACCESS_KEY", "SECRET_ACCESS", "aws_secret", "DIGITALOCEAN_ACCESS_TOKEN", "digitalocean_token"):
            self.assertNotIn(needle, everything)


if __name__ == "__main__":
    unittest.main()

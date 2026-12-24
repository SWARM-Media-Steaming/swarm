"""Issue #677: "Manage the DNS record, firewall rule and setup in the existing
Terraform and droplet scripts."

The demo name is delegated once, by hand, to DigitalOcean's shared nameservers.
Terraform does not manage that delegation. While it exists the zone must stay in
SWARM's DigitalOcean account: those nameservers answer for whichever account
holds the zone, so a deploy that deletes it leaves the name for anyone to claim,
with a trusted certificate for it.

Applies the real Terraform root with mocked providers (no credentials, no state,
nothing contacted), turns the demo name on, then off as documented, and reads
Terraform's own plans.

Needs python3 and terraform. Uses the provider copies `terraform init` left in the
checkout, or else downloads the locked versions from the Terraform registry.
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
ROOT = REPO / "deploy" / "terraform" / "digitalocean"
NAME = "demo.example.com"
ADDRESS = "203.0.113.9"

SCENARIO = f"""
mock_provider "kubernetes" {{
  mock_data "kubernetes_service_v1" {{
    defaults = {{ status = [{{ load_balancer = [{{ ingress = [{{ ip = "203.0.113.8", hostname = "" }}] }}] }}] }}
  }}
}}
mock_provider "digitalocean" {{
  mock_resource "digitalocean_droplet" {{
    defaults = {{ id = "4242", ipv4_address = "{ADDRESS}" }}
  }}
}}
variables {{
  kubeconfig_path    = "/nonexistent"
  digitalocean_token = "not-a-token"
  demo_spaces_bucket = "swarm-media"
  demo_spaces_region = "nyc3"
}}
run "name_on" {{
  variables {{ demo_hostname = "{NAME}" }}
}}
run "name_off" {{
  command = plan
  variables {{ demo_hostname = "" }}
}}
"""


class DemoDnsZone(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        scratch = tempfile.TemporaryDirectory()
        cls.addClassCleanup(scratch.cleanup)
        module = Path(scratch.name) / "deploy" / "terraform" / "digitalocean"
        module.mkdir(parents=True)
        for source in (*ROOT.glob("*.tf"), *ROOT.glob("*.tftpl"), ROOT / ".terraform.lock.hcl"):
            shutil.copy(source, module)
        for shared in ("deploy/demo", "apps"):
            os.symlink(REPO / shared, Path(scratch.name) / shared)
        (module / "demo_dns.tftest.hcl").write_text(SCENARIO)

        # Providers listen on a Unix socket in TMPDIR, whose path must be short.
        env = dict(os.environ, CHECKPOINT_DISABLE="1", TF_IN_AUTOMATION="1", TMPDIR=".")
        env.pop("TF_DATA_DIR", None)

        def terraform(*args):
            return subprocess.run(["terraform", *args], cwd=module, env=env, capture_output=True, text=True, timeout=240)

        installed = ROOT / ".terraform" / "providers"
        init = ["init", "-backend=false", "-input=false", "-no-color"]
        ready = installed.is_dir() and terraform(*init, f"-plugin-dir={installed}").returncode == 0
        if not ready:
            result = terraform(*init)
            if result.returncode:
                raise RuntimeError(f"terraform providers are not available:\n{result.stderr}")

        result = terraform("test", "-json", "-verbose")
        cls.output = result.stdout + result.stderr
        cls.runs = {}
        cls.refused = False
        for line in result.stdout.splitlines():
            event = json.loads(line)
            for kind in ("test_plan", "test_state"):
                if kind in event:
                    cls.runs[event["@testrun"]] = event[kind]
            detail = event.get("diagnostic", {}).get("detail", "")
            if event.get("@testrun") == "name_off" and "digitalocean_domain" in detail:
                cls.refused = "prevent_destroy" in detail

    def test_the_name_points_at_the_droplet_and_opens_https(self):
        self.assertIn("name_on", self.runs, self.output)
        resources = self.runs["name_on"]["root_module"]["resources"]
        values = {item["address"]: item["values"] for item in resources}
        records = [v for address, v in values.items() if address.startswith("digitalocean_record.")]
        self.assertEqual([(r["type"], r["value"]) for r in records], [("A", ADDRESS)])
        rules = values["digitalocean_firewall.demo"]["inbound_rule"]
        self.assertIn(("tcp", "443"), [(rule["protocol"], rule["port_range"]) for rule in rules])

    def test_turning_the_name_off_does_not_give_up_the_delegated_zone(self):
        if self.refused:
            return  # Terraform refusing to delete the zone is also safe.
        self.assertIn("name_off", self.runs, self.output)
        released = [
            change["address"]
            for change in self.runs["name_off"]["resource_changes"]
            if change["type"] == "digitalocean_domain" and "delete" in change["change"]["actions"]
        ]
        self.assertEqual(released, [], f"{NAME} is still delegated to DigitalOcean, and its zone is deleted")


if __name__ == "__main__":
    unittest.main()

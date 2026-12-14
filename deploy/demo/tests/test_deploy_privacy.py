"""Exercise the public deploy step with synthetic settings and no provider access."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml


REPO = Path(__file__).resolve().parents[3]


class DeployPrivacyTests(unittest.TestCase):
    def setUp(self):
        workflow = REPO / ".github/workflows/deploy-digitalocean.yml"
        self.caller = yaml.safe_load(workflow.read_text())["jobs"]["deploy"]
        called = REPO / self.caller["uses"]
        self.job = yaml.safe_load(called.read_text())["jobs"]["deploy"]
        self.step = next(step for step in self.job["steps"] if step.get("name") == "Apply Swarm infrastructure")

    def test_runner_masks_operator_settings_before_printing_step_headers(self):
        for name in ("SWARM_DEMO_SSH_CIDRS", "SWARM_DEMO_ALERT_EMAIL", "SWARM_DEMO_SSH_PUBLIC_KEY"):
            self.assertEqual(self.caller["secrets"][name], "${{ vars." + name + " }}")
            self.assertNotIn("vars." + name, str(self.job))
            self.assertEqual(self.step["env"][name], "${{ secrets." + name + " }}")

    def test_operator_values_stay_private_even_on_removal_and_provider_errors(self):
        # Exercise the workflow's actual shell including the log pipes. A
        # provider can quote an old value, even on stderr after it was cleared.
        stub = r'''
terraform() {
  case "$1" in
    init) ;;
    plan|apply)
      [[ "$2" == -json ]] || return 2
      if [[ -n "$SWARM_DEMO_SSH_CIDRS" ]]; then
        [[ "$TF_VAR_demo_ssh_allowed_cidrs" == '["198.51.100.8/32","2001:db8::8/128"]' ]] || return 3
        [[ "$TF_VAR_demo_alert_email" == "$SWARM_DEMO_ALERT_EMAIL" ]] || return 4
        [[ "$TF_VAR_demo_admin_ssh_public_key" == "$SWARM_DEMO_SSH_PUBLIC_KEY" ]] || return 5
      fi
      echo '{"type":"planned_change","change":{"action":"update","resource":{"addr":"digitalocean_firewall.demo"}}}'
      echo '{"type":"diagnostic","diagnostic":{"severity":"warning","detail":"old@example.invalid 192.0.2.1/32"}}'
      echo "previous address 192.0.2.1/32" >&2
      echo "$TF_VAR_demo_alert_email $TF_VAR_demo_ssh_allowed_cidrs" >&2
      if [[ "$FAIL_STAGE" == "$1" ]]; then return 7; fi
      ;;
    output) echo 192.0.2.99 ;;
    *) return 2 ;;
  esac
}
'''
        for configured, failure in ((True, ""), (False, ""), (True, "plan"), (True, "apply")):
            with self.subTest(configured=configured, failure=failure), tempfile.TemporaryDirectory() as tmp:
                summary = Path(tmp, "summary")
                summary.touch()
                env = {
                    "PATH": os.environ["PATH"], "FAIL_STAGE": failure, "RUNNER_TEMP": tmp,
                    "TF_STATE_REGION": "nyc3", "TF_STATE_BUCKET": "swarm-media",
                    "GITHUB_ENV": str(Path(tmp, "env")), "GITHUB_STEP_SUMMARY": str(summary),
                    "SWARM_DEMO_SSH_CIDRS": "198.51.100.8/32,2001:db8::8/128" if configured else "",
                    "SWARM_DEMO_ALERT_EMAIL": "ops@example.invalid" if configured else "",
                    "SWARM_DEMO_SSH_PUBLIC_KEY": "ssh-ed25519 AAAA ops@example.invalid" if configured else "",
                }
                result = subprocess.run(
                    ["bash", "-eo", "pipefail", "-c", stub + self.step["run"]],
                    env=env, cwd=tmp, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                )
                self.assertEqual(result.returncode, 7 if failure else 0, result.stdout)
                self.assertIn("update digitalocean_firewall.demo", result.stdout)
                public = result.stdout + summary.read_text()
                for value in ("@example.invalid", "192.0.2.1", "198.51.100.8", "2001:db8::8"):
                    self.assertNotIn(value, public)
                if not failure:
                    self.assertIn("192.0.2.99", summary.read_text())


class DemoScriptSyntaxCheckTests(unittest.TestCase):
    """The CI syntax check must catch an error in any demo shell script."""

    SCRIPTS = (
        "deploy/demo/publish-content.sh",
        "deploy/demo/droplet/install_server.sh",
        "deploy/demo/droplet/bootstrap.sh",
    )

    def _check_lines(self):
        workflow = yaml.safe_load((REPO / ".github/workflows/deploy-digitalocean.yml").read_text())
        steps = [s for job in workflow["jobs"].values() for s in job.get("steps", [])]
        step = next(s for s in steps if s.get("name", "").startswith("Test the demo content publisher"))
        return [l for l in step["run"].splitlines() if "bash -n" in l]

    def test_syntax_error_in_any_script_fails_the_check(self):
        for broken in (None,) + self.SCRIPTS:
            with self.subTest(broken=broken), tempfile.TemporaryDirectory() as tmp:
                for rel in self.SCRIPTS:
                    path = Path(tmp) / rel
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text("if then fi (\n" if rel == broken else "true\n")
                result = subprocess.run(
                    ["bash", "-e", "-c", "\n".join(self._check_lines())],
                    cwd=tmp, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode != 0, broken is not None, result.stderr)

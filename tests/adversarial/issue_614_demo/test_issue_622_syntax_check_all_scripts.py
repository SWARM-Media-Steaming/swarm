"""Issue #622: the deploy workflow's syntax check must cover all three demo shell scripts.

Regression: `bash -n a b c` only checks `a`. Runs the workflow's real syntax-check
lines against temp copies where exactly one script is broken.
"""
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
WORKFLOW = REPO / ".github/workflows/deploy-digitalocean.yml"
SCRIPTS = (
    "deploy/demo/publish-content.sh",
    "deploy/demo/droplet/install_server.sh",
    "deploy/demo/droplet/bootstrap.sh",
)


def check_lines():
    lines = [l.strip() for l in WORKFLOW.read_text().splitlines()
             if re.search(r"\bbash -n\b", l)]
    assert lines, "no bash -n line in workflow"
    return lines


class SyntaxCheckCoversEveryScript(unittest.TestCase):
    def run_check(self, broken):
        with tempfile.TemporaryDirectory() as tmp:
            for rel in SCRIPTS:
                p = Path(tmp) / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text("if then fi (\n" if rel == broken else "true\n")
            return subprocess.run(["bash", "-e", "-c", "\n".join(check_lines())],
                                  cwd=tmp, capture_output=True, text=True)

    def test_clean_scripts_pass(self):
        self.assertEqual(self.run_check(None).returncode, 0)

    def test_each_broken_script_fails(self):
        for rel in SCRIPTS:
            with self.subTest(broken=rel):
                self.assertNotEqual(self.run_check(rel).returncode, 0)

    def test_every_script_is_named_in_workflow(self):
        text = "\n".join(check_lines())
        for rel in SCRIPTS:
            self.assertIn(rel, text)

    def test_real_scripts_parse(self):
        for rel in SCRIPTS:
            r = subprocess.run(["bash", "-n", str(REPO / rel)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)


if __name__ == "__main__":
    unittest.main()

"""Issue #613: "The desktop dashboard shows a small `.banner` ("Demo mode: TVs can
browse and play only.", worded "devices" since #712) when demo mode is on, following
`.claude/rules/ui-design-system.md`."

Static checks on apps/server/ui (no browser): the banner exists with the exact
text, is hidden until the status says demo mode, uses the shared `.banner`
component with tokens only (no inline style, no new hex colour), and the poll
that reads `get_status` drives it from `status.demo_mode`.
"""
import pathlib
import re
import sys
import unittest

UI = pathlib.Path(__file__).resolve().parents[3] / "apps" / "server" / "ui"


class DemoBanner(unittest.TestCase):
    def setUp(self):
        self.html = (UI / "index.html").read_text(encoding="utf-8")
        self.css = (UI / "style.css").read_text(encoding="utf-8")
        self.js = (UI / "app.js").read_text(encoding="utf-8")

    def banner_tag(self):
        match = re.search(r'<div[^>]*id="demoModeBanner"[^>]*>', self.html)
        self.assertIsNotNone(match, "demoModeBanner element missing")
        return match.group(0)

    def test_banner_text_and_component(self):
        tag = self.banner_tag()
        self.assertRegex(tag, r'class="[^"]*\bbanner\b')
        self.assertNotIn("style=", tag, "no inline styles (ui-design-system)")
        self.assertIn("Demo mode: devices can browse and play only.", self.html)

    def test_banner_is_hidden_until_demo_mode(self):
        self.assertRegex(self.banner_tag(), r'class="[^"]*\bd-none\b')
        self.assertRegex(self.js, r'demoModeBanner"\)\.classList\.toggle\("d-none",\s*!status\.demo_mode\)')

    def test_banner_css_uses_tokens_not_new_colours(self):
        block = re.search(r"\.banner\s*\{[^}]*\}", self.css)
        self.assertIsNotNone(block, ".banner rule missing")
        self.assertIsNone(re.search(r"#[0-9a-fA-F]{3,8}\b|rgba?\(", block.group(0)))
        self.assertIn("var(--", block.group(0))

    def test_banner_not_a_setting(self):
        # "never shown in the normal UI": no toggle for demo mode in the dashboard.
        for text in (self.html, self.js):
            self.assertNotIn('data-config="demo_mode"', text)
        self.assertNotIn('id="demoMode"', self.html)


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0], "-v"])

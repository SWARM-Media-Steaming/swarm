"""Issue #740: a subtitle file must not be able to tie up the iPhone app.

"Subtitles that arrive separately as WebVTT are shown and can be switched off."

SWARM Server passes on the text of a subtitle file as it is, also of one that
was downloaded from OpenSubtitles or came with the media. The app reads it on
the queue that also delivers every answer of the SWARM service, so a file that
takes minutes to read keeps the captions away and the service out of reach.
The app's real Captions.swift is built for this Mac and reads files of an
ordinary size, which start with an ordinary caption.

Run: python3 -B tests/adversarial/security/issue_740_captions/test_captions.py
"""
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
CAPTIONS = HERE.parents[3] / "clients" / "mobile" / "iosApp" / "Captions.swift"

SIZE = 200_000
# Reading a file takes well under a second when it is read once.
LIMIT_SECS = 20


class CaptionsTest(unittest.TestCase):
    def test_a_hostile_subtitle_file_is_read_quickly(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
            (folder / "main.swift").write_text((HERE / "driver.swift").read_text())
            subprocess.run(["xcrun", "swiftc", "-swift-version", "5", "-target", "arm64-apple-ios16.0-macabi",
                            "-sdk", sdk, "-Fsystem", f"{sdk}/System/iOSSupport/System/Library/Frameworks",
                            "main.swift", str(CAPTIONS), "-o", "driver"], cwd=folder, check=True)
            cases = {
                # First, so that a failure below is the hostile text's doing.
                "ordinary text": "word " * (SIZE // 5),
                "tags that never end": "<" * SIZE,
                "tags with a name that never end": "<i" * (SIZE // 2),
            }
            for case, text in cases.items():
                with self.subTest(case):
                    (folder / "captions.vtt").write_text(
                        f"WEBVTT\n\n00:01.000 --> 00:02.000\n<i>Hello</i>\n\n00:03.000 --> 00:04.000\n{text}\n")
                    try:
                        ran = subprocess.run([str(folder / "driver"), str(folder / "captions.vtt")],
                                             capture_output=True, text=True, timeout=LIMIT_SECS)
                    except subprocess.TimeoutExpired:
                        self.fail(f"still reading {SIZE // 1000} KB of captions after {LIMIT_SECS} s")
                    self.assertEqual(ran.stdout.strip(), "Hello", ran.stderr[-300:])


if __name__ == "__main__":
    unittest.main()

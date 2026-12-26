"""Issue #740: a subtitle file must not be able to freeze the iPhone app.

"Subtitles that arrive separately as WebVTT are shown and can be switched off."

SWARM Server passes on the text of a subtitle file as it is, also of one that
was downloaded from OpenSubtitles or came with the media. The app lays the text
of a caption out on its main thread, where a run of emoji takes time that grows
with the cube of its length, so a file of a few kilobytes stops every button.
The app's real Player.swift and Captions.swift are built for Mac Catalyst and
show files that start with an ordinary caption. Nothing opens a window.

Run: python3 -B tests/adversarial/security/issue_740_caption_display/test_caption_display.py
"""
import http.server
import io
import subprocess
import tempfile
import threading
import unittest
import wave
from pathlib import Path

HERE = Path(__file__).resolve().parent
APP = HERE.parents[3] / "clients" / "mobile" / "iosApp"

# Showing an ordinary file and switching it off takes well under a second.
LIMIT_SECS = 20
FLAG = "\U0001F1FA\U0001F1F8"
CASES = {
    # First, so that a failure below is the hostile text's doing.
    "ordinary captions": ["How are you?"],
    "one caption of flags, 40 KB": [FLAG * 5_000],
    "one caption of smileys, 200 KB": ["\U0001F600" * 50_000],
    "many captions at the same time, 2 KB each": [FLAG * 250] * 500,
}


def silence():
    song = io.BytesIO()
    with wave.open(song, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(8_000)
        out.writeframes(bytes(80_000))
    return song.getvalue()


def build(folder):
    sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
    support = f"{sdk}/System/iOSSupport"
    swiftc = ["xcrun", "swiftc", "-swift-version", "5", "-target", "arm64-apple-ios16.0-macabi", "-sdk", sdk,
              "-Fsystem", f"{support}/System/Library/Frameworks", "-Xcc", "-isystem", "-Xcc", f"{support}/usr/include"]
    subprocess.run([*swiftc, "-parse-as-library", "-module-name", "SwarmKit", "-emit-module", "-emit-library",
                    "-static", "-o", "libSwarmKit.a", str(APP / "Tests/Player/SwarmKit.swift")], cwd=folder, check=True)
    (folder / "main.swift").write_text((HERE / "driver.swift").read_text())
    subprocess.run([*swiftc, "-suppress-warnings", "-I", ".", "main.swift", str(APP / "Player.swift"),
                    str(APP / "Captions.swift"), "libSwarmKit.a", "-o", "driver"], cwd=folder, check=True)


class CaptionDisplayTest(unittest.TestCase):
    def test_a_hostile_caption_is_shown_and_can_be_switched_off(self):
        song = silence()
        captions = {}

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                name, kind = self.path.lstrip("/").rsplit(".", 1)
                body = captions[name] if kind == "vtt" else song
                self.send_response(200)
                self.send_header("Content-Type", "text/vtt" if kind == "vtt" else "audio/wav")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.daemon_threads = True
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with tempfile.TemporaryDirectory() as folder:
            build(Path(folder))
            for number, (case, texts) in enumerate(CASES.items()):
                with self.subTest(case):
                    captions[str(number)] = ("WEBVTT\n\n" + "".join(
                        f"00:00.000 --> 02:00.000\n{text}\n\n" for text in ["Hello", *texts])).encode()
                    try:
                        ran = subprocess.run(
                            [f"{folder}/driver", f"http://127.0.0.1:{server.server_address[1]}/{number}"],
                            capture_output=True, text=True, timeout=LIMIT_SECS)
                    except subprocess.TimeoutExpired:
                        self.fail(f"the app's main thread was still busy with the caption after {LIMIT_SECS} s")
                    self.assertEqual(ran.stdout.strip(), "Hello cleared", ran.stderr[-300:])


if __name__ == "__main__":
    unittest.main()

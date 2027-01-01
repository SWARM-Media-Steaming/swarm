"""Player.swift with Apple's AVPlayer against a server that answers as SWARM Server does.

It is built for Mac Catalyst, so it needs neither Xcode nor a simulator, and no
case depends on sound coming out, which a CI machine may not have.

Run: python3 -B clients/mobile/iosApp/Tests/Player/player_test.py
"""
import http.server
import json
import subprocess
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import imageio_ffmpeg

HERE = Path(__file__).resolve().parent
APP = HERE.parents[1]
FLAGS = "\U0001F1FA\U0001F1F8" * 1_000


def build(folder):
    sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
    support = f"{sdk}/System/iOSSupport"
    swiftc = ["xcrun", "swiftc", "-swift-version", "5", "-target", "arm64-apple-ios16.0-macabi", "-sdk", sdk,
              "-Fsystem", f"{support}/System/Library/Frameworks", "-Xcc", "-isystem", "-Xcc", f"{support}/usr/include"]
    subprocess.run([*swiftc, "-parse-as-library", "-module-name", "SwarmKit", "-emit-module", "-emit-library",
                    "-static", "-o", "libSwarmKit.a", str(HERE / "SwarmKit.swift")], cwd=folder, check=True)
    (folder / "main.swift").write_text((HERE / "driver.swift").read_text())
    subprocess.run([*swiftc, "-suppress-warnings", "-I", ".", "main.swift", str(APP / "Player.swift"),
                    str(APP / "Captions.swift"), "libSwarmKit.a", "-o", "driver"], cwd=folder, check=True)


class PlayerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        folder = Path(temporary.name)
        build(folder)
        cls.driver = str(folder / "driver")
        # Some Macs have no AAC encoder in afconvert. Use the same FFmpeg as
        # the simulator video fixture to generate six seconds of silence.
        subprocess.run([
            imageio_ffmpeg.get_ffmpeg_exe(), "-loglevel", "error", "-f", "lavfi",
            "-i", "anullsrc=r=44100:cl=stereo", "-t", "6", "-c:a", "aac", "segment.aac",
        ], cwd=folder, check=True)
        segment = (folder / "segment.aac").read_bytes()
        # 120 seconds of a title that is still being converted: no end marker.
        playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-PLAYLIST-TYPE:EVENT\n" + "".join(
            f"#EXTINF:6.000,\nsegment{n}.aac\n" for n in range(20))

        restarted = threading.Event()

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                _, kind, name = self.path.split("/")
                asking = self.headers.get("Range") == "bytes=0-0"
                if kind == "silent" or (kind == "forgotten-silently" and not asking):
                    time.sleep(120)
                    return
                if kind == "restarting" and not restarted.is_set():
                    self.send_response(503)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    if asking:
                        restarted.set()
                    return
                found = kind == "converted"
                body = (segment if name.endswith("aac") else playlist.encode()) if found else b""
                content_type = "audio/aac" if name.endswith("aac") else "application/vnd.apple.mpegurl"
                if name.endswith(".vtt"):
                    body = b"WEBVTT\n\n00:00.000 --> 02:00.000\n<i>First line</i>\n"
                    if name.startswith("flood"):
                        body += f"\n00:00.000 --> 02:00.000\n{FLAGS}\n".encode() * 20
                    content_type = "text/vtt"
                self.send_response(200 if found else 404)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.daemon_threads = True
        server.block_on_close = False
        threading.Thread(target=server.serve_forever, daemon=True).start()
        cls.addClassCleanup(server.shutdown)
        cls.url = f"http://127.0.0.1:{server.server_address[1]}"

    def hear(self, path, enough, secs, *orders):
        """Everything heard until enough(event), or until secs have passed."""
        process = subprocess.Popen([self.driver, f"{self.url}/{path}", *orders], stdout=subprocess.PIPE,
                                   stderr=subprocess.DEVNULL, text=True)
        limit = threading.Timer(secs, process.kill)
        limit.start()
        heard = []
        with process:
            for line in process.stdout:
                heard.append(json.loads(line))
                if enough(heard[-1]):
                    break
            limit.cancel()
            process.kill()
        return heard

    def test_a_title_still_being_converted_opens_at_its_start_and_can_be_seeked(self):
        heard = self.hear("converted/index.m3u8", lambda e: False, 8)
        progress = [e for e in heard if e["event"] == "progress"]
        self.assertGreaterEqual(progress[-1]["duration"], 100_000)
        positions = [e["position"] for e in progress]
        # A CI machine's macOS is not ours, so a failure shows the whole path.
        self.assertLess(max(positions), 10_000, positions)

    def test_external_subtitles_appear_and_can_be_switched_off(self):
        cases = {
            "an ordinary caption": ("index.m3u8", "First line"),
            # A long run of emoji on screen would freeze the app.
            "far more text than a screen holds": ("flood.m3u8", f"First line\n{FLAGS}"[:500]),
        }
        for case, (name, text) in cases.items():
            with self.subTest(case):
                heard = self.hear(f"converted/{name}", lambda e: e["event"] == "captions", 15, "captions")
                self.assertEqual(heard[-1], {"event": "captions", "text": text, "cleared": True})

    def test_a_stream_that_cannot_go_on_says_why(self):
        cases = {
            "server restarting": ("restarting/song.wav", 25, "expired"),
            "forgotten file": ("forgotten/song.wav", 20, "expired"),
            "forgotten conversion": ("forgotten/index.m3u8", 20, "expired"),
            "forgotten while the player only waits": ("forgotten-silently/song.wav", 25, "expired"),
            "server gone quiet": ("silent/song.wav", 75, "failed"),
        }
        with ThreadPoolExecutor() as pool:
            runs = {case: pool.submit(self.hear, path, lambda e: e["event"] in ("expired", "failed"), secs)
                    for case, (path, secs, _) in cases.items()}
        for case, run in runs.items():
            with self.subTest(case):
                self.assertEqual(run.result()[-1]["event"], cases[case][2])

    def test_music_resumes_after_a_call_only_when_it_should(self):
        cases = {
            "a call": (["call-begins", "call-ends-resume"], True),
            "iOS does not say to resume": (["call-begins", "call-ends"], False),
            "paused before the call": (["pause", "call-begins", "call-ends-resume"], False),
            "the network changes during the call": (["call-begins", "hold", "restore", "call-ends-resume"], True),
            "the call begins during a network check": (["hold", "call-begins", "call-ends-resume"], True),
        }
        for case, (orders, resumes) in cases.items():
            with self.subTest(case):
                heard = self.hear("converted/index.m3u8", lambda e: e["event"] == "done", 20, *orders)
                self.assertEqual(heard[-1]["event"], "done")
                self.assertEqual("resume" in [e["event"] for e in heard], resumes)


if __name__ == "__main__":
    unittest.main()

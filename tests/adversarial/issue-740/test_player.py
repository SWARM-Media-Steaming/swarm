"""Issue #740: the app's real Player.swift, playing real streams with Apple's AVPlayer.

Player.swift is compiled for Mac Catalyst, which the Command Line Tools can do
without Xcode, and reads from a loopback server that answers as SWARM Server
does. SwarmKit.swift stands in for the Kotlin half. The sound is silence.

Run: python3 -B tests/adversarial/issue-740/test_player.py [PlayerTest.<name>]
"""
import http.server
import json
import queue
import re
import subprocess
import tempfile
import threading
import time
import unittest
import wave
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
APP = HERE.parents[2] / "clients" / "mobile" / "iosApp"

# Player.swift gives up on a stream that stays silent for 45 seconds.
GIVES_UP_WITHIN = 75
SONG_SECS = 240
SONG_BYTES_PER_SEC = 44_100 * 4


def build(folder):
    sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()
    support = f"{sdk}/System/iOSSupport"
    swiftc = [
        "xcrun", "swiftc", "-swift-version", "5", "-target", "arm64-apple-ios16.0-macabi", "-sdk", sdk,
        "-Fsystem", f"{support}/System/Library/Frameworks", "-Xcc", "-isystem", "-Xcc", f"{support}/usr/include",
    ]
    subprocess.run([*swiftc, "-parse-as-library", "-module-name", "SwarmKit", "-emit-module", "-emit-library",
                    "-static", "-o", "libSwarmKit.a", str(HERE / "SwarmKit.swift")], cwd=folder, check=True)
    (folder / "main.swift").write_text((HERE / "driver.swift").read_text())
    subprocess.run([*swiftc, "-suppress-warnings", "-I", ".", "main.swift", str(APP / "Player.swift"),
                    str(APP / "Captions.swift"), "libSwarmKit.a", "-o", "driver"], cwd=folder, check=True)


def silence(path, secs):
    with wave.open(str(path), "wb") as out:
        out.setnchannels(2)
        out.setsampwidth(2)
        out.setframerate(44_100)
        out.writeframes(bytes(secs * SONG_BYTES_PER_SEC))


class Stream:
    """One playback session on a server, which can be told to behave differently."""

    def __init__(self, files):
        self.answer = "normal"
        stream = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def handle(self):
                try:
                    super().handle()
                except ConnectionError:
                    pass  # The player hung up, as players do.

            def do_GET(self):
                try:
                    stream.serve(self, files[self.path.lstrip("/")])
                except OSError:
                    self.close_connection = True

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.server.block_on_close = False
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def silent(self):
        while self.answer == "nothing":
            time.sleep(0.1)

    def serve(self, request, data):
        self.silent()
        if self.answer != "normal":
            request.send_response(self.answer)
            request.send_header("Content-Length", "0")
            request.end_headers()
            return
        start, end = 0, len(data) - 1
        asked = re.match(r"bytes=(\d+)-(\d*)", request.headers.get("Range", ""))
        if asked:
            start, end = int(asked[1]), min(end, int(asked[2] or end))
        request.send_response(206 if asked else 200)
        kinds = {"wav": "audio/wav", "aac": "audio/aac", "m3u8": "application/vnd.apple.mpegurl"}
        request.send_header("Content-Type", kinds[request.path.rsplit(".")[-1]])
        request.send_header("Accept-Ranges", "bytes")
        request.send_header("Content-Length", str(end - start + 1))
        if asked:
            request.send_header("Content-Range", f"bytes {start}-{end}/{len(data)}")
        request.end_headers()
        # Twice as fast as it plays, so the player never holds the whole song.
        chunk = SONG_BYTES_PER_SEC // 5
        for at in range(start, end + 1, chunk):
            self.silent()
            if self.answer != "normal":
                request.close_connection = True
                return
            request.wfile.write(data[at:min(at + chunk, end + 1)])
            if end - at > chunk:
                time.sleep(0.1)


class Playing:
    """The player at work on one stream."""

    def __init__(self, driver, url):
        self.heard = []
        self.process = subprocess.Popen([driver, url], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, text=True)
        self.lines = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.put(json.loads(line))

    def order(self, order):
        self.process.stdin.write(order + "\n")
        self.process.stdin.flush()

    def wait(self, wanted, secs):
        """The first event from now on that is wanted, or None."""
        until = time.monotonic() + secs
        while (left := until - time.monotonic()) > 0:
            try:
                event = self.lines.get(timeout=left)
            except queue.Empty:
                return None
            self.heard.append(event)
            if wanted(event):
                return event
        return None

    def runs(self, after=0, secs=20):
        return self.wait(lambda e: e["event"] == "progress" and e["playing"] and not e["buffering"]
                         and e["position"] >= after, secs)

    def outcome(self, secs):
        event = self.wait(lambda e: e["event"] in ("expired", "failed", "ended"), secs)
        return event and event["event"]

    def close(self):
        self.process.kill()
        self.process.wait()
        self.process.stdout.close()
        self.process.stdin.close()


class PlayerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.folder.cleanup)
        folder = Path(cls.folder.name)
        build(folder)
        cls.driver = str(folder / "driver")
        silence(folder / "song.wav", SONG_SECS)
        silence(folder / "segment.wav", 6)
        subprocess.run(["afconvert", "-f", "adts", "-d", "aac", "segment.wav", "segment.aac"], cwd=folder, check=True)
        # What the server's `-hls_playlist_type event` writes while a title is
        # still being converted: no end marker, and no preferred start.
        playlist = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n" \
                   "#EXT-X-PLAYLIST-TYPE:EVENT\n"
        segments = {f"segment{n}.aac": (folder / "segment.aac").read_bytes() for n in range(20)}
        playlist += "".join(f"#EXTINF:6.000,\n{name}\n" for name in segments)
        cls.files = {"song.wav": (folder / "song.wav").read_bytes(), "converted.m3u8": playlist.encode(), **segments}

    def play(self, path, answer="normal"):
        stream = Stream(self.files)
        stream.answer = answer
        playing = Playing(self.driver, f"{stream.url}/{path}")
        self.addCleanup(stream.server.shutdown)
        self.addCleanup(setattr, stream, "answer", 404)
        self.addCleanup(playing.close)
        return stream, playing

    # "Many library files are MKV, which AVPlayer cannot open, so those must
    # arrive as HLS and not fail." and "direct play and HLS, resume"
    def test_a_title_being_converted_starts_at_its_beginning(self):
        _, playing = self.play("converted.m3u8")
        started = playing.runs()
        self.assertIsNotNone(started, playing.heard)
        self.assertLess(started["position"], 3_000, "skipped the start of the title (milliseconds)")

    # "Follow the shared session rules": a seek inside the part that is already
    # converted stays in the stream, which needs its length so far.
    def test_a_title_being_converted_tells_how_much_can_be_seeked(self):
        _, playing = self.play("converted.m3u8")
        known = playing.wait(lambda e: e["event"] == "progress" and e["duration"] >= 100_000, 10)
        self.assertIsNotNone(known, f"120 s were ready, last heard {playing.heard[-1:]}")

    # "recovery from an expired session"
    def test_a_session_the_server_forgot_is_reported_as_expired(self):
        def opened(path):
            _, playing = self.play(path, answer=404)
            return playing.outcome(20)

        def forgotten_while_paused():
            stream, playing = self.play("song.wav")
            if not playing.runs(after=1_000):
                return "never started"
            playing.order("pause")
            stream.answer = 404
            playing.order("play")
            return playing.outcome(GIVES_UP_WITHIN)

        with ThreadPoolExecutor() as pool:
            cases = {
                "a file opened again": pool.submit(opened, "song.wav"),
                "a converted title opened again": pool.submit(opened, "converted.m3u8"),
                "a file played on after a pause": pool.submit(forgotten_while_paused),
            }
        for case, result in cases.items():
            with self.subTest(case):
                self.assertEqual(result.result(), "expired")

    # "so the user is told why a connection failed and can try again. No endless spinner."
    def test_a_server_that_stops_answering_ends_the_wait(self):
        def lost(answer, first):
            stream, playing = self.play("song.wav", answer="normal" if first else answer)
            if first and not playing.runs(after=1_000):
                return "never started"
            stream.answer = answer
            return playing.outcome(GIVES_UP_WITHIN)

        with ThreadPoolExecutor() as pool:
            cases = {
                "silent from the start": pool.submit(lost, "nothing", False),
                "silent while playing": pool.submit(lost, "nothing", True),
                "unreachable while playing": pool.submit(lost, 503, True),
            }
        for case, result in cases.items():
            with self.subTest(case):
                self.assertIn(result.result(), ("failed", "expired"), "the player waits without end")

    # "Pause for calls ..., and resume after a call only when iOS says to."
    def test_music_resumes_after_a_call_that_changed_the_network(self):
        for case, orders in {
            "same network": [],
            "the call moved the phone to another network": ["network-changed"],
        }.items():
            with self.subTest(case):
                _, playing = self.play("song.wav")
                self.assertIsNotNone(playing.runs(after=500))
                playing.order("call-begins")
                self.assertIsNotNone(playing.wait(lambda e: e["event"] == "paused", 5))
                for order in orders:
                    playing.order(order)
                playing.order("call-ends")
                self.assertIsNotNone(playing.wait(lambda e: e["event"] == "resume", 5), "music stayed paused")


if __name__ == "__main__":
    unittest.main()

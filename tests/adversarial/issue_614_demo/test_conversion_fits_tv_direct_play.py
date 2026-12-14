"""Issue #614: "converts it with `ffmpeg` to H.264/AAC MP4 at 1080p or lower so
the server never transcodes".

The server plays a file directly only when it fits the TV's capability profile:
no wider or taller than `max_width` x `max_height`, and H.264 no higher than the
level in the TV's `h264:<profile>@<level>` token (see `direct_compatible` in
crates/swarm-media/src/transcode.rs). Both TV clients always send the baseline
profile's H.264 token first, and the server uses the first token that matches,
so the baseline limits are what every TV gets. This suite reads those limits
from the clients' own baseline profiles and drives the publisher's real
convert_video() with real ffmpeg/ffprobe on small generated sources shaped like
the films the issue allows ("Blender open films (CC-BY)"; the issue's own
example title is Sintel, whose usual download is a 2048x872 H.264/AAC file).

Requires ffmpeg and ffprobe on PATH. Fails, rather than skips, when they are
missing, so the suite cannot pass without running.

Run: python3 -B tests/adversarial/issue_614_demo/test_conversion_fits_tv_direct_play.py
"""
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


def _baseline(text, label):
    width = re.search(r"max_width:\s*(\d+)", text)
    height = re.search(r"max_height:\s*(\d+)", text)
    level = re.search(r'"h264:[a-z0-9]+@(\d+)\.(\d+)"', text)
    if not (width and height and level):
        raise AssertionError(f"could not read the baseline capability profile of the {label}")
    return int(width.group(1)), int(height.group(1)), int(level.group(1)) * 10 + int(level.group(2))


def tv_limits():
    """The tightest (width, height, H.264 level) across the TV clients' baselines."""
    core = (REPO / "crates" / "swarm-core" / "src" / "capability.rs").read_text()
    body = core[core.index("fn fire_tv_baseline"):]
    profiles = [_baseline(body[: body.index("\n    }\n")], "Fire TV client")]
    roku = REPO / "clients" / "tv-roku" / "src" / "source" / "Capability.bs"
    if roku.exists():
        profiles.append(_baseline(roku.read_text(), "Roku client"))
    return tuple(min(values) for values in zip(*profiles))


def make_source(directory, size, video_codec, audio_codec, extra=()):
    source = Path(directory) / f"source-{size}.mkv"
    subprocess.run(
        [
            "ffmpeg", "-nostdin", "-loglevel", "error",
            "-f", "lavfi", "-i", f"testsrc=size={size}:rate=10:duration=1",
            "-f", "lavfi", "-i", "sine=duration=1",
            "-c:v", video_codec, *extra, "-pix_fmt", "yuv420p", "-c:a", audio_codec, "-shortest", str(source),
        ],
        check=True,
    )  # fmt: skip
    return source


class ConvertedVideoPlaysDirectlyOnEveryTv(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        missing = [tool for tool in ("ffmpeg", "ffprobe") if shutil.which(tool) is None]
        if missing:
            raise RuntimeError(f"{' and '.join(missing)} must be installed to run this suite")
        cls.max_width, cls.max_height, cls.max_level = tv_limits()

    def convert(self, size, video_codec, audio_codec, extra=()):
        with tempfile.TemporaryDirectory() as directory:
            source = make_source(directory, size, video_codec, audio_codec, extra)
            output = Path(directory) / "converted.mp4"
            pc.convert_video(source, output)
            return {s["codec_type"]: s for s in pc.probe(output)["streams"]}

    def assert_plays_without_transcoding(self, streams, source_label):
        video, audio = streams["video"], streams["audio"]
        self.assertEqual(video["codec_name"], "h264", source_label)
        self.assertEqual(audio["codec_name"], "aac", source_label)
        self.assertEqual(video.get("pix_fmt"), "yuv420p", source_label)
        width, height = int(video["width"]), int(video["height"])
        self.assertTrue(
            width <= self.max_width and height <= self.max_height,
            f"{source_label}: the published video is {width}x{height}, but the TVs accept at most "
            f"{self.max_width}x{self.max_height}, so the demo server would transcode it",
        )
        level = int(video.get("level", 0))
        self.assertLessEqual(
            level,
            self.max_level,
            f"{source_label}: the published H.264 is level {level / 10:.1f}, but the TVs accept at most "
            f"level {self.max_level / 10:.1f}, so the demo server would transcode it",
        )

    def test_control_a_720p_scope_h264_film_already_fits(self):
        # Tears of Steel 720p, which content.yaml lists today, is 1280x534.
        self.assert_plays_without_transcoding(self.convert("1280x534", "libx264", "aac"), "1280x534 H.264/AAC")

    def test_a_2k_h264_film_is_brought_inside_the_tv_frame(self):
        # Sintel's common download (sintel-2048-stereo.mp4) is 2048x872
        # H.264/AAC. It is under 1080 lines, so today it is copied unchanged.
        self.assert_plays_without_transcoding(self.convert("2048x872", "libx264", "aac"), "2048x872 H.264/AAC")

    def test_a_4k_scope_film_is_brought_inside_the_tv_frame(self):
        # A 2.39:1 4K master. Scaling only the height to 1080 leaves it about
        # 2580 pixels wide.
        self.assert_plays_without_transcoding(self.convert("3840x1608", "mpeg4", "ac3"), "3840x1608 MPEG-4/AC-3")

    def test_a_1080p_h264_file_above_the_tv_level_is_not_copied_as_is(self):
        # A 1080p H.264 file flagged level 5.1 meets every other copy rule.
        streams = self.convert("1920x1080", "libx264", "aac", ("-profile:v", "high", "-level", "5.1"))
        self.assert_plays_without_transcoding(streams, "1920x1080 H.264 High@5.1/AAC")


if __name__ == "__main__":
    unittest.main()

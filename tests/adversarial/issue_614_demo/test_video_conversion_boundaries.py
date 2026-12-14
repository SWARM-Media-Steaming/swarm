"""Issue #614: "converts it with `ffmpeg` to H.264/AAC MP4 at 1080p or lower so
the server never transcodes".

Drives the publisher's real convert_video() with real ffmpeg/ffprobe on small
generated sources at the edges the content list allows (public-domain TV from
archive.org comes in many frame sizes). Requires ffmpeg and ffprobe on PATH;
fails, rather than skips, when they are missing so the suite cannot pass
without running.

Run: python3 tests/adversarial/issue_614_demo/test_video_conversion_boundaries.py
"""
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


def make_source(directory, size, video_codec, audio_codec, name="source.mkv"):
    source = Path(directory) / name
    subprocess.run(
        [
            "ffmpeg", "-nostdin", "-loglevel", "error",
            "-f", "lavfi", "-i", f"testsrc=size={size}:rate=10:duration=1",
            "-f", "lavfi", "-i", "sine=duration=1",
            "-c:v", video_codec, "-c:a", audio_codec, "-shortest", str(source),
        ],
        check=True,
    )  # fmt: skip
    return source


class ConversionBoundaries(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        missing = [tool for tool in ("ffmpeg", "ffprobe") if shutil.which(tool) is None]
        if missing:
            raise RuntimeError(f"{' and '.join(missing)} must be installed to run this suite")

    def assert_playable_without_transcoding(self, source, directory):
        output = Path(directory) / "converted.mp4"
        pc.convert_video(source, output)
        streams = {s["codec_type"]: s for s in pc.probe(output)["streams"]}
        self.assertEqual(streams["video"]["codec_name"], "h264")
        self.assertLessEqual(int(streams["video"]["height"]), 1080)
        self.assertEqual(streams["audio"]["codec_name"], "aac")
        return streams

    def test_an_odd_height_mpeg4_source_is_converted(self):
        # A 640x361 MPEG-4 Part 2 / AC-3 file, the kind of old digitised TV
        # archive.org hosts. Today ffmpeg refuses it ("height not divisible by
        # 2"), so the publish run fails for a valid public-domain title.
        for size in ("640x361", "479x359"):
            with self.subTest(size=size), tempfile.TemporaryDirectory() as directory:
                source = make_source(directory, size, "mpeg4", "ac3")
                self.assert_playable_without_transcoding(source, directory)

    def test_an_oversized_odd_width_source_is_brought_down_to_1080p(self):
        # Control: a source taller than 1080 lines is scaled down.
        with tempfile.TemporaryDirectory() as directory:
            source = make_source(directory, "2047x1153", "mpeg4", "ac3")
            streams = self.assert_playable_without_transcoding(source, directory)
            self.assertEqual(int(streams["video"]["height"]), 1080)


if __name__ == "__main__":
    unittest.main()

"""Issue #614: "converts it with `ffmpeg` to H.264/AAC MP4 at 1080p or lower so
the server never transcodes".

A 720p H.264 video with MP3 audio, whose whole file sits just inside the TVs'
bitrate limit, is an ordinary source: only its audio has to change. The
publisher copies the video and turns the MP3 into 160 kbit/s AAC, which makes
the file heavier than the source. It then measures its own result, finds it
just over the limit, and refuses the title, so the publish run fails for a
valid file instead of producing one the TVs play as it is.

The test builds that source with real ffmpeg (choosing the video bitrate so
the source counts between 11.85 and 11.99 Mbit/s on the server, the way
`direct_peak_bps` in crates/swarm-media/src/transcode.rs weighs a file) and
requires the publisher's real convert_video() to produce an H.264/AAC MP4 of
1080 lines or fewer that the server would stream unchanged to a Fire TV
(`max_bitrate` 12 Mbit/s in crates/swarm-core/src/capability.rs).

Requires ffmpeg and ffprobe on PATH. Fails, rather than skips, when they are
missing, so the suite cannot pass without running.

Run: python3 -B tests/adversarial/issue_614_demo/test_conversion_accepts_a_fitting_h264_source.py
"""
import json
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

WINDOW = (11_850_000, 11_990_000)


def fire_tv_max_bitrate():
    core = (REPO / "crates" / "swarm-core" / "src" / "capability.rs").read_text()
    body = core[core.index("fn fire_tv_baseline"):]
    match = re.search(r"max_bitrate:\s*([0-9_]+)", body)
    if not match:
        raise AssertionError("could not read the Fire TV baseline max_bitrate")
    return int(match.group(1).replace("_", ""))


def server_counted_bitrate(path):
    """direct_peak_bps: max(file average, video + audio stream bitrates) * 5 / 4."""
    info = json.loads(
        subprocess.run(
            ["ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams", str(path)],
            check=True, capture_output=True, text=True,
        ).stdout
    )  # fmt: skip
    fmt = info["format"]
    average = int(int(fmt["size"]) * 8 / float(fmt["duration"]))
    streams = {}
    for stream in info["streams"]:
        streams.setdefault(stream["codec_type"], stream)
    stream_sum = sum(int(streams[kind].get("bit_rate", 0) or 0) for kind in ("video", "audio") if kind in streams)
    return max(average, stream_sum) * 5 // 4, streams


def make_source(directory, video_kbps):
    source = Path(directory) / f"source-{video_kbps}.mkv"
    rate = f"{video_kbps}k"
    subprocess.run(
        [
            "ffmpeg", "-nostdin", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=6",
            "-f", "lavfi", "-i", "sine=duration=6",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-profile:v", "high", "-level", "4.0",
            "-b:v", rate, "-minrate", rate, "-maxrate", rate, "-bufsize", "2M", "-x264-params", "nal-hrd=cbr",
            "-c:a", "libmp3lame", "-b:a", "64k", "-shortest", str(source),
        ],
        check=True,
    )  # fmt: skip
    return source


class FittingSourceIsPublished(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        missing = [tool for tool in ("ffmpeg", "ffprobe") if shutil.which(tool) is None]
        if missing:
            raise RuntimeError(f"{' and '.join(missing)} must be installed to run this suite")
        cls.limit = fire_tv_max_bitrate()

    def test_a_720p_h264_mp3_source_just_inside_the_tv_bitrate_is_converted(self):
        with tempfile.TemporaryDirectory() as directory:
            source = None
            for video_kbps in range(9300, 9700, 20):
                candidate = make_source(directory, video_kbps)
                counted, streams = server_counted_bitrate(candidate)
                if WINDOW[0] <= counted <= WINDOW[1]:
                    source = candidate
                    break
                candidate.unlink()
            self.assertIsNotNone(source, "could not build a source inside the bitrate window")
            self.assertLessEqual(counted, self.limit)
            self.assertEqual((streams["video"]["codec_name"], streams["video"]["height"]), ("h264", 720))

            output = Path(directory) / "converted.mp4"
            try:
                pc.convert_video(source, output)
            except pc.PublishError as error:
                self.fail(
                    f"a 720p H.264/MP3 source counted at {counted} bit/s (TV limit {self.limit}) "
                    f"was refused instead of converted: {error}"
                )
            out_counted, out_streams = server_counted_bitrate(output)
            self.assertEqual(out_streams["video"]["codec_name"], "h264")
            self.assertEqual(out_streams["audio"]["codec_name"], "aac")
            self.assertLessEqual(int(out_streams["video"]["height"]), 1080)
            self.assertLessEqual(
                out_counted, self.limit, "the published file would be transcoded for a Fire TV"
            )


if __name__ == "__main__":
    unittest.main()

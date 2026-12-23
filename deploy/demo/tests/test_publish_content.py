"""Tests for deploy/demo/publish_content.py, driven through publish() and main()
with an in-memory bucket. Run: python3 -m unittest discover -s deploy/demo/tests
"""
import contextlib
import hashlib
import io
import shutil
import subprocess
import sys
import tempfile
import unittest
import urllib.request
import urllib.response
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

import publish_content as pc  # noqa: E402


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class FakeBucket:
    """An in-memory stand-in for the bucket. Records every write."""

    def __init__(self, objects=None):
        self.objects = dict(objects or {})  # key -> (bytes, metadata)
        self.writes = []
        self.deletes = []

    def head(self, key):
        if key not in self.objects:
            return None
        data, metadata = self.objects[key]
        return pc.ObjectInfo(size=len(data), metadata=dict(metadata))

    def get_bytes(self, key):
        return self.objects[key][0] if key in self.objects else None

    def put_file(self, key, path, metadata, content_type):
        self.put_bytes(key, Path(path).read_bytes(), metadata, content_type)

    def put_bytes(self, key, data, metadata, content_type):
        self.objects[key] = (data, dict(metadata))
        self.writes.append(key)

    def list_keys(self, prefix):
        return [key for key in self.objects if key.startswith(prefix)]

    def delete(self, key):
        self.deletes.append(key)
        del self.objects[key]


SOURCES = {
    "https://download.blender.org/movie.mov": b"movie-source-bytes",
    "https://download.blender.org/movie-en.srt": b"1\n00:00:01,000 --> 00:00:02,000\nHello\n",
    "https://archive.org/download/ep/ep.mp4": b"episode-source-bytes",
    "https://incompetech.com/a.mp3": b"track-a",
    "https://incompetech.com/b.mp3": b"track-b",
}


def entry_document(**overrides):
    def media(entry_id, media_type, url, path, **extra):
        entry = {
            "id": entry_id,
            "media_type": media_type,
            "title": entry_id.title(),
            "source_url": url,
            "sha256": sha(SOURCES[url]),
            "license": "CC-BY 3.0",
            "license_url": "https://creativecommons.org/licenses/by/3.0/",
            "credit": f"Credit for {entry_id}",
            "path": path,
        }
        entry.update(extra)
        return entry

    entries = [
        media(
            "movie", "movie", "https://download.blender.org/movie.mov", "Movies/Movie (2010)/Movie (2010).mp4",
            subtitles=[
                {
                    "source_url": "https://download.blender.org/movie-en.srt",
                    "sha256": sha(SOURCES["https://download.blender.org/movie-en.srt"]),
                    "path": "Movies/Movie (2010)/Movie (2010).en.srt",
                }
            ],
        ),
        media("episode", "episode", "https://archive.org/download/ep/ep.mp4", "TV Shows/Show (1954)/Season 01/Show - S01E01.mp4"),
        media("track-a", "music", "https://incompetech.com/a.mp3", "Music/Artist/Album/01 - A.m4a"),
        media("track-b", "music", "https://incompetech.com/b.mp3", "Music/Artist/Album/02 - B.m4a"),
    ]
    document = {"version": 1, "entries": entries}
    document.update(overrides)
    return document


def fake_fetch(sources, calls=None):
    def fetch(url, destination, expected_sha, limit):
        if calls is not None:
            calls.append(url)
        data = sources[url]
        if sha(data) != expected_sha:
            raise pc.ChecksumMismatch(f"Checksum mismatch for {url}")
        Path(destination).write_bytes(data)
        return len(data)

    return fetch


def fake_convert(source, destination):
    Path(destination).write_bytes(b"MP4:" + Path(source).read_bytes())


def fake_convert_music(source, destination):
    Path(destination).write_bytes(b"M4A:" + Path(source).read_bytes())


class Publisher:
    """Runs publish() against a FakeBucket the way the workflow does."""

    def __init__(self, bucket=None):
        self.bucket = bucket or FakeBucket()
        self.fetched = []

    def run(self, document=None, **options):
        entries = pc.parse_content(document or entry_document())
        with tempfile.TemporaryDirectory() as workdir:
            return pc.publish(
                entries,
                pc.GuardedStorage(self.bucket),
                Path(workdir),
                fetch=options.pop("fetch", fake_fetch(SOURCES, self.fetched)),
                convert=options.pop("convert", fake_convert),
                convert_music=options.pop("convert_music", fake_convert_music),
                log=lambda _line: None,
                **options,
            )


class PublishTests(unittest.TestCase):
    def test_first_run_uploads_converted_video_subtitles_credits_and_manifest(self):
        publisher = Publisher()
        result = publisher.run()

        objects = publisher.bucket.objects
        self.assertEqual(
            sorted(key[len(pc.PREFIX):] for key in objects),
            sorted(
                [
                    "CREDITS.txt",
                    "Movies/Movie (2010)/Movie (2010).en.srt",
                    "Movies/Movie (2010)/Movie (2010).mp4",
                    "Music/Artist/Album/01 - A.m4a",
                    "Music/Artist/Album/02 - B.m4a",
                    "TV Shows/Show (1954)/Season 01/Show - S01E01.mp4",
                    "manifest.json",
                ]
            ),
        )
        self.assertTrue(all(key.startswith("demo-media/") for key in publisher.bucket.writes))
        # Video and music are converted; subtitles are copied unchanged.
        self.assertEqual(objects["demo-media/Movies/Movie (2010)/Movie (2010).mp4"][0], b"MP4:movie-source-bytes")
        self.assertEqual(objects["demo-media/Music/Artist/Album/01 - A.m4a"][0], b"M4A:track-a")
        # The manifest is written last and describes what was uploaded.
        self.assertEqual(publisher.bucket.writes[-1], pc.MANIFEST_KEY)
        import json

        manifest = json.loads(objects[pc.MANIFEST_KEY][0])
        listed = {item["path"]: item for item in manifest["files"]}
        self.assertEqual(set(listed), set(result.files))
        for path, item in listed.items():
            body = objects[pc.PREFIX + path][0]
            self.assertEqual((item["size"], item["sha256"]), (len(body), sha(body)), path)
        self.assertIn("CREDITS.txt", listed)

    def test_second_run_with_an_unchanged_list_uploads_and_downloads_nothing(self):
        publisher = Publisher()
        first = publisher.run()
        writes_after_first = len(publisher.bucket.writes)
        publisher.fetched.clear()

        second = publisher.run()

        self.assertEqual(len(publisher.bucket.writes), writes_after_first)
        self.assertEqual(second.uploaded, [])
        self.assertEqual(publisher.fetched, [])
        self.assertEqual(second.files, first.files)

    def test_adding_a_title_uploads_only_the_new_title_credits_and_manifest(self):
        publisher = Publisher()
        small = entry_document()
        small["entries"] = small["entries"][:3]
        publisher.run(small)
        publisher.bucket.writes.clear()

        publisher.run(entry_document())

        self.assertEqual(
            sorted(publisher.bucket.writes),
            sorted(["demo-media/Music/Artist/Album/02 - B.m4a", "demo-media/CREDITS.txt", pc.MANIFEST_KEY]),
        )

    def test_a_download_with_the_wrong_checksum_is_refused_and_nothing_is_published(self):
        sources = dict(SOURCES)
        sources["https://incompetech.com/a.mp3"] = b"tampered"
        publisher = Publisher()

        with self.assertRaises(pc.ChecksumMismatch):
            publisher.run(fetch=fake_fetch(sources))

        self.assertNotIn(pc.MANIFEST_KEY, publisher.bucket.objects)

    def test_real_download_refuses_a_mismatch_and_reports_both_checksums(self):
        class Serve(urllib.request.BaseHandler):
            def https_open(self, request):
                return urllib.response.addinfourl(io.BytesIO(b"not what was promised"), {}, request.full_url, 200)

        opener = urllib.request.OpenerDirector()
        opener.add_handler(Serve())
        expected = sha(b"what was promised")
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "out.bin"
            with self.assertRaises(pc.ChecksumMismatch) as caught:
                pc.download("https://download.blender.org/x.mov", target, expected, 1024, opener=opener)
            self.assertIn(expected, str(caught.exception))
            self.assertIn(sha(b"not what was promised"), str(caught.exception))
            self.assertFalse(target.exists())

            target.write_bytes(b"")
            good = sha(b"not what was promised")
            self.assertEqual(pc.download("https://download.blender.org/x.mov", target, good, 1024, opener=opener), 21)

    def test_main_fails_with_a_clear_message_on_a_checksum_mismatch(self):
        import yaml

        document = entry_document()
        document["entries"][0]["sha256"] = "0" * 64
        with tempfile.TemporaryDirectory() as directory:
            content = Path(directory) / "content.yaml"
            content.write_text(yaml.safe_dump(document))
            bucket = FakeBucket()
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
                code = pc.main(["--content", str(content)], storage=bucket, base_url=None, fetch=fake_fetch(SOURCES))
        self.assertEqual(code, 1)
        self.assertIn("Checksum mismatch", stderr.getvalue())
        self.assertEqual(bucket.objects, {})

    def test_prune_removes_unlisted_demo_files_only_and_leaves_the_state_alone(self):
        state_key = "swarm/production.tfstate"
        bucket = FakeBucket({state_key: (b"state", {}), "demo-media/Old/old.mp4": (b"old", {})})
        publisher = Publisher(bucket)

        without_prune = publisher.run()
        self.assertIn("demo-media/Old/old.mp4", bucket.objects)
        self.assertNotIn("Old/old.mp4", without_prune.files)

        with_prune = publisher.run(prune=True)
        self.assertEqual(with_prune.deleted, ["Old/old.mp4"])
        self.assertNotIn("demo-media/Old/old.mp4", bucket.objects)
        self.assertEqual(bucket.objects[state_key], (b"state", {}))
        self.assertEqual(bucket.deletes, ["demo-media/Old/old.mp4"])

    def test_dry_run_changes_nothing(self):
        publisher = Publisher()
        result = publisher.run(dry_run=True)
        self.assertEqual(publisher.bucket.writes, [])
        self.assertIn("Music/Artist/Album/01 - A.m4a", result.uploaded)
        self.assertEqual(publisher.fetched, [])

    def test_credits_carry_the_attribution_each_licence_requires(self):
        publisher = Publisher()
        publisher.run()
        credits = publisher.bucket.objects["demo-media/CREDITS.txt"][0].decode()
        for needle in (
            "Credit for movie",
            "https://creativecommons.org/licenses/by/3.0/",
            "https://download.blender.org/movie.mov",
            "Movies/Movie (2010)/Movie (2010).en.srt",
            "converted",
        ):
            self.assertIn(needle, credits)


class ArtworkTests(unittest.TestCase):
    JPEG = b"\xff\xd8\xff picture"

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        for name in ("poster.jpg", "cover.jpg"):
            (self.folder / name).write_bytes(self.JPEG + name.encode())

    def document(self, index, artwork):
        document = entry_document()
        document["entries"][index]["artwork"] = artwork
        return document

    def test_pictures_get_the_names_the_server_looks_for_and_upload_once(self):
        cases = {
            (0, "poster", "poster.jpg"): "Movies/Movie (2010)/images/Movie (2010)-tmdb-poster.jpg",
            (1, "season-poster", "poster.jpg"): "TV Shows/Show (1954)/Season 01/images/Show - S01E01-tmdb-season-poster.jpg",
            (2, "cover", "cover.jpg"): "Music/Artist/Album/images/album-cover.jpg",
            (2, "artist", "cover.jpg"): "Music/Artist/Album/images/artist-photo.jpg",
        }
        for (index, kind, file), path in cases.items():
            with self.subTest(kind):
                publisher = Publisher()
                document = self.document(index, {kind: file})
                first = publisher.run(document, artwork_dir=self.folder)
                data = (self.folder / file).read_bytes()
                self.assertEqual(publisher.bucket.objects[pc.PREFIX + path][0], data)
                self.assertEqual(first.files[path], {"size": len(data), "sha256": sha(data)})
                self.assertIn(path, publisher.bucket.objects["demo-media/CREDITS.txt"][0].decode())
                self.assertEqual(publisher.run(document, artwork_dir=self.folder).uploaded, [])

    def test_bad_artwork_is_refused(self):
        for artwork in ({"cover": "cover.jpg"}, {"poster": "../poster.jpg"}, {"poster": "poster.png"}, ["poster.jpg"]):
            with self.subTest(artwork), self.assertRaises(pc.PublishError):
                pc.parse_content(self.document(0, artwork))
        (self.folder / "fake.jpg").write_bytes(b"not a picture")
        for file in ("fake.jpg", "missing.jpg"):
            with self.subTest(file), self.assertRaises(pc.PublishError):
                Publisher().run(self.document(0, {"poster": file}), artwork_dir=self.folder)

    def test_every_shipped_title_has_artwork_that_exists(self):
        entries = pc.load_content(HERE.parent / "content.yaml")
        folders = {art.path.rsplit("/", 1)[0] for entry in entries for art in entry.artwork}
        for entry in entries:
            self.assertIn(entry.path.rsplit("/", 1)[0] + "/images", folders, entry.id)
            for art in entry.artwork:
                self.assertTrue((pc.ARTWORK_DIR / art.file).read_bytes().startswith(b"\xff\xd8\xff"), art.file)


class GuardTests(unittest.TestCase):
    def test_keys_outside_the_demo_prefix_are_refused_before_reaching_the_bucket(self):
        bucket = FakeBucket()
        guarded = pc.GuardedStorage(bucket)
        for key in (
            "swarm/production.tfstate",
            "demo-media/../swarm/production.tfstate",
            "demo-media/",
            "demo-media//x.mp4",
            "other/demo-media/x.mp4",
            "/demo-media/x.mp4",
            "demo-media\\..\\x",
        ):
            with self.subTest(key=key):
                with self.assertRaises(pc.PublishError):
                    guarded.put_bytes(key, b"x", {}, "text/plain")
                with self.assertRaises(pc.PublishError):
                    guarded.delete(key)
                with self.assertRaises(pc.PublishError):
                    guarded.head(key)
        self.assertEqual((bucket.writes, bucket.deletes), ([], []))

    def test_a_listing_that_returns_a_foreign_key_stops_prune(self):
        class Leaky(FakeBucket):
            def list_keys(self, prefix):
                return ["swarm/production.tfstate"]

        bucket = Leaky({"swarm/production.tfstate": (b"state", {})})
        with self.assertRaises(pc.PublishError):
            Publisher(bucket).run(prune=True)
        self.assertEqual(bucket.deletes, [])


class ContentListTests(unittest.TestCase):
    def test_the_shipped_list_is_valid_and_covers_every_kind_of_title(self):
        entries = pc.load_content(HERE.parent / "content.yaml")
        kinds = {entry.media_type for entry in entries}
        self.assertEqual(kinds, {"movie", "episode", "music"})
        albums = {}
        for entry in entries:
            if entry.media_type == "music":
                albums.setdefault(entry.path.rsplit("/", 1)[0], []).append(entry)
        self.assertTrue(any(len(tracks) >= 2 for tracks in albums.values()), "needs a music album")
        self.assertGreaterEqual(sum(len(entry.subtitles) for entry in entries), 3)
        for entry in entries:
            self.assertTrue(entry.license and entry.license_url and entry.credit, entry.id)

    def test_invalid_entries_are_rejected(self):
        def with_change(change):
            document = entry_document()
            change(document["entries"][0])
            return document

        cases = {
            "path escapes the library": lambda e: e.update(path="../escape.mp4"),
            "absolute path": lambda e: e.update(path="/etc/x.mp4"),
            "backslash": lambda e: e.update(path="Movies\\x.mp4"),
            "dot segment": lambda e: e.update(path="Movies/./x.mp4"),
            "empty segment": lambda e: e.update(path="Movies//x.mp4"),
            "wrong extension for video": lambda e: e.update(path="Movies/x/x.mkv"),
            "music as mp3": lambda e: e.update(media_type="music", subtitles=[], path="Music/A/B/01 - C.mp3"),
            "reserved name": lambda e: e.update(path="CREDITS.txt"),
            "no folder": lambda e: e.update(path="x.mp4"),
            "plain http source": lambda e: e.update(source_url="http://download.blender.org/x.mov"),
            "unapproved host": lambda e: e.update(source_url="https://example.com/x.mov"),
            "look-alike host": lambda e: e.update(source_url="https://download.blender.org.evil.example/x.mov"),
            "credentials in url": lambda e: e.update(source_url="https://user:pw@download.blender.org/x.mov"),
            "short checksum": lambda e: e.update(sha256="abc"),
            "missing credit": lambda e: e.pop("credit"),
            "unknown media type": lambda e: e.update(media_type="game"),
            "bad id": lambda e: e.update(id="Not Valid"),
            "subtitle with the wrong extension": lambda e: e["subtitles"][0].update(path="Movies/Movie (2010)/x.vtt"),
        }
        for name, change in cases.items():
            with self.subTest(name):
                with self.assertRaises(pc.PublishError):
                    pc.parse_content(with_change(change))

    def test_duplicate_ids_and_library_paths_are_rejected(self):
        duplicate_id = entry_document()
        duplicate_id["entries"][1]["id"] = duplicate_id["entries"][0]["id"]
        duplicate_path = entry_document()
        duplicate_path["entries"][1]["path"] = duplicate_path["entries"][0]["path"].upper()
        for document in (duplicate_id, duplicate_path, {"version": 1, "entries": []}, {"version": 2}):
            with self.assertRaises(pc.PublishError):
                pc.parse_content(document)


class ConversionTests(unittest.TestCase):
    GOOD_VIDEO = {
        "codec_name": "h264", "pix_fmt": "yuv420p", "profile": "High", "width": 1280, "height": 720, "level": 31,
    }  # fmt: skip

    def stream_info(self, video=None, audio=None, bit_rate=4_000_000):
        streams = []
        if video is not None:
            streams.append(dict({"codec_type": "video"}, **video))
        if audio is not None:
            streams.append(dict({"codec_type": "audio"}, **audio))
        # ffprobe's -show_format: a ten-minute file at bit_rate bit/s.
        file_format = {"duration": "600.000000", "size": str(bit_rate * 600 // 8), "bit_rate": str(bit_rate)}
        return {"streams": streams, "format": file_format}

    def test_plan_copies_what_every_tv_already_plays_and_encodes_the_rest(self):
        good_video = self.GOOD_VIDEO
        cases = [
            ("h264 and aac are copied", good_video, {"codec_name": "aac", "channels": 2}, ["copy"], ["copy"]),
            ("5.1 aac is downmixed", good_video, {"codec_name": "aac", "channels": 6}, ["copy"], ["aac", "-ac"]),
            ("mp3 audio becomes aac", good_video, {"codec_name": "mp3", "channels": 2}, ["copy"], ["aac"]),
            ("4k video is scaled down", dict(good_video, width=3840, height=2160), {"codec_name": "aac", "channels": 2}, ["libx264"], ["copy"]),
            ("mpeg4 video is encoded", dict(good_video, codec_name="mpeg4"), {"codec_name": "aac", "channels": 2}, ["libx264"], ["copy"]),
            ("10-bit h264 is encoded", dict(good_video, pix_fmt="yuv420p10le", profile="High 10"), None, ["libx264"], None),
        ]
        for name, video, audio, want_video, want_audio in cases:
            with self.subTest(name):
                args = pc.plan_video_args(self.stream_info(video, audio))
                self.assertEqual(args[args.index("-c:v") + 1], want_video[0])
                if want_audio is None:
                    self.assertNotIn("-c:a", args)
                else:
                    self.assertEqual(args[args.index("-c:a") + 1], want_audio[0])
                    if "-ac" in want_audio:
                        self.assertEqual(args[args.index("-ac") + 1], "2")
                # Source metadata and embedded subtitles never reach the library.
                self.assertIn("-sn", args)
                self.assertEqual(args[args.index("-map_metadata") + 1], "-1")
        with self.assertRaises(pc.PublishError):
            pc.plan_video_args(self.stream_info(None, {"codec_name": "aac"}))

    def test_a_file_too_heavy_for_the_tvs_is_encoded_with_a_bitrate_cap(self):
        # The server weighs a file at 5/4 of its average bitrate against the
        # Fire TV's 12 Mbit/s, so 10 Mbit/s would be transcoded there.
        aac = {"codec_name": "aac", "channels": 2}
        light = pc.plan_video_args(self.stream_info(self.GOOD_VIDEO, aac, bit_rate=9_000_000))
        self.assertEqual(light[light.index("-c:v") + 1], "copy")
        heavy = pc.plan_video_args(self.stream_info(self.GOOD_VIDEO, aac, bit_rate=10_000_000))
        self.assertEqual(heavy[heavy.index("-c:v") + 1], "libx264")
        self.assertEqual(heavy[heavy.index("-maxrate:v") + 1], "8M")
        self.assertEqual(heavy[heavy.index("-bufsize:v") + 1], "16M")
        self.assertEqual(heavy[heavy.index("-vf") + 1], "scale=1280:720,setsar=1")

    def test_non_square_pixels_become_square_at_the_same_picture_shape(self):
        # 720x480 DVD-style video stored with 32:27 pixels shows as 16:9.
        widescreen = dict(self.GOOD_VIDEO, codec_name="mpeg2video", width=720, height=480, sample_aspect_ratio="32:27")
        args = pc.plan_video_args(self.stream_info(widescreen, None))
        self.assertEqual(args[args.index("-vf") + 1], "scale=852:480,setsar=1")
        for unknown in ("0:1", "N/A", "100:1"):
            with self.subTest(sample_aspect_ratio=unknown):
                args = pc.plan_video_args(self.stream_info(dict(widescreen, sample_aspect_ratio=unknown), None))
                self.assertEqual(args[args.index("-vf") + 1], "scale=720:480,setsar=1")

    def test_converted_output_must_be_h264_aac_that_every_tv_plays_as_is(self):
        video = {"codec_name": "h264", "pix_fmt": "yuv420p", "width": 1920, "height": 1080, "level": 41}
        aac = {"codec_name": "aac"}
        pc.check_video_output(self.stream_info(video, aac, bit_rate=8_000_000))
        for name, info in {
            "too tall": self.stream_info(dict(video, height=1440), aac),
            "wrong codec": self.stream_info(dict(video, codec_name="hevc"), aac),
            "wrong audio": self.stream_info(video, {"codec_name": "mp3"}),
            "too heavy": self.stream_info(video, aac, bit_rate=10_000_000),
            "bitrate unknown": dict(self.stream_info(video, aac), format={}),
        }.items():
            with self.subTest(name), self.assertRaises(pc.PublishError):
                pc.check_video_output(info)


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "ffmpeg is not installed")
class RealFfmpegTests(unittest.TestCase):
    def make_source(self, directory, size, video_codec, audio_codec):
        source = Path(directory) / "source.mkv"
        subprocess.run(
            [
                "ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", f"testsrc=size={size}:rate=10:duration=1",
                "-f", "lavfi", "-i", "sine=duration=1", "-c:v", video_codec, "-pix_fmt", "yuv420p", "-c:a", audio_codec, "-shortest", str(source),
            ],
            check=True,
        )  # fmt: skip
        return source

    def streams(self, path):
        return {s["codec_type"]: s for s in pc.probe(path)["streams"]}

    def test_oversized_mpeg4_video_becomes_h264_aac_at_1080p_or_lower(self):
        with tempfile.TemporaryDirectory() as directory:
            source = self.make_source(directory, "2560x1440", "mpeg4", "ac3")
            output = Path(directory) / "out.mp4"
            pc.convert_video(source, output)
            streams = self.streams(output)
            self.assertEqual(streams["video"]["codec_name"], "h264")
            self.assertEqual(streams["audio"]["codec_name"], "aac")
            self.assertEqual(streams["video"]["height"], 1080)

    def test_mp3_song_becomes_one_aac_track(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "song.mp3"
            subprocess.run(
                ["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=1", str(source)],
                check=True,
            )
            output = Path(directory) / "song.m4a"
            pc.convert_audio(source, output)
            self.assertEqual([s["codec_name"] for s in pc.probe(output)["streams"]], ["aac"])

    def test_h264_aac_source_is_remuxed_without_re_encoding(self):
        with tempfile.TemporaryDirectory() as directory:
            source = self.make_source(directory, "640x360", "libx264", "aac")
            args = pc.plan_video_args(pc.probe(source))
            self.assertEqual(args[args.index("-c:v") + 1], "copy")
            output = Path(directory) / "out.mp4"
            pc.convert_video(source, output)
            self.assertEqual(self.streams(output)["video"]["codec_name"], "h264")


class AnonymousAccessTests(unittest.TestCase):
    BASE = "https://bucket.nyc3.digitaloceanspaces.com"

    def setUp(self):
        self.files = {"Music/a.m4a": {"size": 3, "sha256": sha(b"abc")}}
        self.manifest = pc.build_manifest(self.files)

    def requester(self, overrides=None):
        answers = {
            f"{self.BASE}/demo-media/manifest.json": (200, self.manifest),
            f"{self.BASE}/demo-media/Music/a.m4a": (200, b""),
            f"{self.BASE}/swarm/production.tfstate": (403, b""),
            f"{self.BASE}/": (403, b""),
        }
        answers.update(overrides or {})
        return lambda url, method="GET", opener=None: answers[url]

    def test_passes_when_the_demo_prefix_is_public_and_the_rest_is_private(self):
        pc.verify_anonymous_access(self.BASE, self.files, self.manifest, self.requester())

    def test_fails_when_something_is_public_that_must_not_be_or_the_reverse(self):
        cases = {
            "state is public": {f"{self.BASE}/swarm/production.tfstate": (200, b"")},
            "bucket listing is public": {f"{self.BASE}/": (200, b"<ListBucketResult>")},
            "a demo file is private": {f"{self.BASE}/demo-media/Music/a.m4a": (403, b"")},
            "manifest is private": {f"{self.BASE}/demo-media/manifest.json": (403, b"")},
            "manifest is stale": {f"{self.BASE}/demo-media/manifest.json": (200, b"{}")},
        }
        for name, overrides in cases.items():
            with self.subTest(name), self.assertRaises(pc.PublishError):
                pc.verify_anonymous_access(self.BASE, self.files, self.manifest, self.requester(overrides))


if __name__ == "__main__":
    unittest.main()

"""Issue #614: the demo content pipeline, end to end, through the real code.

The publisher's command line runs against the real S3Storage class, backed by
an in-memory stand-in for the Spaces API that keeps each object's ACL (private
unless the upload asks for public-read, like Spaces). An anonymous view of that
bucket answers only public objects. The droplet's real sync script then fills a
library from that anonymous view only. No network, no credentials, no ffmpeg:
the download and conversion steps are replaced with deterministic fakes.

Standard library only. Run: python3 tests/adversarial/issue_614_demo/test_publish_to_droplet_round_trip.py
"""
import contextlib
import hashlib
import io
import json
import os
import sys
import tempfile
import types
import unittest
import urllib.error
import urllib.parse
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
sys.path.insert(0, str(REPO / "deploy" / "demo"))
sys.path.insert(0, str(REPO / "deploy" / "demo" / "droplet"))

import publish_content as pc  # noqa: E402
import sync_content  # noqa: E402

BUCKET = "swarm-media"
REGION = "nyc3"
PUBLIC_BASE = f"https://{BUCKET}.{REGION}.digitaloceanspaces.com"
STATE_KEY = "swarm/production.tfstate"


def sha(data):
    return hashlib.sha256(data).hexdigest()


# ---------------------------------------------------------------------------
# An in-memory Spaces bucket reached through a fake boto3 client.


class FakeClientError(Exception):
    def __init__(self, response, operation):
        super().__init__(operation)
        self.response = response


class FakeSpaces:
    def __init__(self):
        self.objects = {}  # key -> {"body", "acl", "metadata"}
        self.calls = []  # (operation, bucket, key, acl)
        self.client_kwargs = None

    def put(self, key, body, acl="private", metadata=None):
        self.objects[key] = {"body": body, "acl": acl, "metadata": dict(metadata or {})}

    def public_keys(self):
        return {key for key, obj in self.objects.items() if obj["acl"] == "public-read"}

    def writes(self):
        return [call for call in self.calls if call[0] in ("upload_file", "put_object", "delete_object")]

    # -- the anonymous HTTPS view (what anyone on the internet can read) --
    def anonymous(self, url, method="GET", opener=None):
        parsed = urllib.parse.urlsplit(url)
        assert f"{parsed.scheme}://{parsed.netloc}" == PUBLIC_BASE, url
        if parsed.path in ("", "/"):
            return 403, b""  # the bucket listing is private
        key = urllib.parse.unquote(parsed.path[1:])
        obj = self.objects.get(key)
        if obj is None or obj["acl"] != "public-read":
            return 403, b""
        return 200, obj["body"] if method == "GET" else b""

    def open_for_droplet(self, url):
        status, body = self.anonymous(url)
        if status != 200:
            raise urllib.error.HTTPError(url, status, "Forbidden", {}, None)
        return io.BytesIO(body)


class FakeClient:
    def __init__(self, spaces):
        self._spaces = spaces

    def _record(self, operation, bucket, key, acl=None):
        self._spaces.calls.append((operation, bucket, key, acl))

    def head_object(self, Bucket, Key):
        self._record("head_object", Bucket, Key)
        obj = self._spaces.objects.get(Key)
        if obj is None:
            raise FakeClientError({"Error": {"Code": "404"}}, "HeadObject")
        return {"ContentLength": len(obj["body"]), "Metadata": dict(obj["metadata"])}

    def get_object(self, Bucket, Key):
        self._record("get_object", Bucket, Key)
        obj = self._spaces.objects.get(Key)
        if obj is None:
            raise FakeClientError({"Error": {"Code": "NoSuchKey"}}, "GetObject")
        return {"Body": io.BytesIO(obj["body"])}

    def upload_file(self, Filename, Bucket, Key, ExtraArgs=None):
        extra = ExtraArgs or {}
        self._record("upload_file", Bucket, Key, extra.get("ACL"))
        self._spaces.put(Key, Path(Filename).read_bytes(), extra.get("ACL", "private"), extra.get("Metadata"))

    def put_object(self, Bucket, Key, Body, ACL="private", Metadata=None, ContentType=None):
        self._record("put_object", Bucket, Key, ACL)
        self._spaces.put(Key, bytes(Body), ACL, Metadata)

    def delete_object(self, Bucket, Key):
        self._record("delete_object", Bucket, Key)
        self._spaces.objects.pop(Key, None)

    def get_paginator(self, name):
        assert name == "list_objects_v2", name
        spaces = self._spaces

        class Paginator:
            def paginate(self, Bucket, Prefix=""):
                spaces.calls.append(("list_objects_v2", Bucket, Prefix, None))
                keys = sorted(key for key in spaces.objects if key.startswith(Prefix))
                yield {"Contents": [{"Key": key} for key in keys]}

        return Paginator()

    def __getattr__(self, name):
        # put_object_acl, put_bucket_acl, put_bucket_policy, copy_object, ...
        raise AssertionError(f"the publisher made an unexpected S3 call: {name}")


def fake_boto_modules(spaces):
    boto3 = types.ModuleType("boto3")

    def client(service, **kwargs):
        assert service == "s3", service
        spaces.client_kwargs = kwargs
        return FakeClient(spaces)

    boto3.client = client
    botocore = types.ModuleType("botocore")
    config = types.ModuleType("botocore.config")
    config.Config = lambda **kwargs: kwargs
    exceptions = types.ModuleType("botocore.exceptions")
    exceptions.ClientError = FakeClientError
    botocore.config = config
    botocore.exceptions = exceptions
    return {"boto3": boto3, "botocore": botocore, "botocore.config": config, "botocore.exceptions": exceptions}


# ---------------------------------------------------------------------------
# Content list, downloads and conversion (deterministic stand-ins)

SOURCES = {
    "https://download.blender.org/demo/movie.mov": b"movie-source",
    "https://download.blender.org/demo/movie-en.srt": b"1\n00:00:01,000 --> 00:00:02,000\nHello\n",
    "https://download.blender.org/demo/movie-fr.srt": b"1\n00:00:01,000 --> 00:00:02,000\nBonjour\n",
    "https://archive.org/download/ep/ep.mp4": b"episode-source",
    "https://incompetech.com/music/a.mp3": b"track-a",
    "https://incompetech.com/music/b.mp3": b"track-b",
    "https://incompetech.com/music/c.mp3": b"track-c",
}


def entry(entry_id, media_type, url, path, subtitles=()):
    return {
        "id": entry_id,
        "media_type": media_type,
        "title": entry_id,
        "source_url": url,
        "sha256": sha(SOURCES[url]),
        "license": "Creative Commons Attribution 4.0",
        "license_url": "https://creativecommons.org/licenses/by/4.0/",
        "credit": f"Credit line for {entry_id}",
        "path": path,
        "subtitles": [{"source_url": u, "sha256": sha(SOURCES[u]), "path": p} for u, p in subtitles],
    }


MOVIE = entry(
    "movie", "movie", "https://download.blender.org/demo/movie.mov",
    "Movies/Amélie & Co #1 (2010)/Amélie & Co #1 (2010).mp4",
    subtitles=[
        ("https://download.blender.org/demo/movie-en.srt", "Movies/Amélie & Co #1 (2010)/Amélie & Co #1 (2010).en.srt"),
        ("https://download.blender.org/demo/movie-fr.srt", "Movies/Amélie & Co #1 (2010)/Amélie & Co #1 (2010).fr.srt"),
    ],
)  # fmt: skip
EPISODE = entry(
    "episode", "episode", "https://archive.org/download/ep/ep.mp4",
    "TV Shows/Show (1954)/Season 01/Show - S01E01 - Pilot?.mp4",
)  # fmt: skip
TRACK_A = entry("track-a", "music", "https://incompetech.com/music/a.mp3", "Music/AC+DC Tribute/Album/01 - A.m4a")
TRACK_B = entry("track-b", "music", "https://incompetech.com/music/b.mp3", "Music/AC+DC Tribute/Album/02 - B.m4a")
TRACK_C = entry("track-c", "music", "https://incompetech.com/music/c.mp3", "Music/AC+DC Tribute/Album/03 - C.m4a")


def fetch(url, destination, expected_sha256, limit):
    data = SOURCES[url]
    if sha(data) != expected_sha256:
        raise pc.ChecksumMismatch(f"Checksum mismatch for {url}")
    Path(destination).write_bytes(data)
    return len(data)


def convert(source, destination):
    Path(destination).write_bytes(b"H264-AAC-MP4:" + Path(source).read_bytes())


def convert_music(source, destination):
    Path(destination).write_bytes(b"AAC-M4A:" + Path(source).read_bytes())


class Pipeline(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.library = self.root / "droplet" / "library"
        self.scratch = self.root / "droplet" / "sync-tmp"
        self.spaces = FakeSpaces()
        # The Terraform state already lives in the same bucket, private.
        self.spaces.put(STATE_KEY, b'{"secret": "state"}', "private")
        environment = {
            "TF_STATE_BUCKET": BUCKET,
            "TF_STATE_REGION": REGION,
            "TF_STATE_ACCESS_KEY_ID": "FAKEKEYID",
            "TF_STATE_SECRET_ACCESS_KEY": "fake-secret",
        }
        for patcher in (
            mock.patch.dict(sys.modules, fake_boto_modules(self.spaces)),
            mock.patch.dict(os.environ, environment),
            # content.yaml is YAML; JSON is YAML too. Parsed by the real parse_content.
            mock.patch.object(pc, "load_content", lambda path: pc.parse_content(json.loads(Path(path).read_text()))),
            mock.patch.object(sync_content, "_open", self.spaces.open_for_droplet),
        ):
            patcher.start()
            self.addCleanup(patcher.stop)

    def publish(self, entries, *flags):
        content = self.root / "content.json"
        content.write_text(json.dumps({"version": 1, "entries": list(entries)}))
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = pc.main(["--content", str(content), *flags], fetch=fetch, convert=convert, convert_music=convert_music, anonymous=self.spaces.anonymous)
        return code, out.getvalue() + err.getvalue()

    def droplet_sync(self):
        return sync_content.sync(PUBLIC_BASE + "/demo-media", str(self.library), str(self.scratch), log=lambda _l: None)

    def library_tree(self):
        found = {}
        for folder, _dirs, names in os.walk(self.library):
            for name in names:
                full = Path(folder, name)
                found[full.relative_to(self.library).as_posix()] = full.read_bytes()
        return found

    def demo_objects(self):
        return {key[len("demo-media/"):]: obj for key, obj in self.spaces.objects.items() if key.startswith("demo-media/")}

    def assert_rest_of_bucket_private(self):
        self.assertEqual(self.spaces.objects[STATE_KEY]["acl"], "private")
        self.assertEqual(self.spaces.anonymous(f"{PUBLIC_BASE}/{STATE_KEY}"), (403, b""))
        for operation, bucket, key, acl in self.spaces.calls:
            self.assertEqual(bucket, BUCKET)
            if operation in ("upload_file", "put_object", "delete_object"):
                self.assertTrue(key.startswith("demo-media/"), f"{operation} touched {key!r}")
            if operation == "list_objects_v2":
                self.assertEqual(key, "demo-media/")

    # Issue #614 acceptance: "Running the publish workflow from an empty
    # `demo-media/` prefix uploads converted MP4s, subtitles, `CREDITS.txt` and
    # `manifest.json`. Running it again with no list changes uploads nothing."
    def test_first_run_publishes_everything_publicly_and_a_second_run_uploads_nothing(self):
        code, output = self.publish([MOVIE, EPISODE, TRACK_A, TRACK_B])
        self.assertEqual(code, 0, output)
        self.assertEqual(self.spaces.client_kwargs["endpoint_url"], f"https://{REGION}.digitaloceanspaces.com")

        objects = self.demo_objects()
        expected = {
            MOVIE["path"], EPISODE["path"], TRACK_A["path"], TRACK_B["path"],
            *(sub["path"] for sub in MOVIE["subtitles"]), "CREDITS.txt", "manifest.json",
        }  # fmt: skip
        self.assertEqual(set(objects), expected)
        # Video and music were converted, subtitles copied.
        self.assertEqual(objects[MOVIE["path"]]["body"], b"H264-AAC-MP4:movie-source")
        self.assertEqual(objects[MOVIE["subtitles"][0]["path"]]["body"], SOURCES[MOVIE["subtitles"][0]["source_url"]])
        self.assertEqual(objects[TRACK_A["path"]]["body"], b"AAC-M4A:track-a")
        # Every demo object is public-read; the manifest was the last upload.
        self.assertEqual({k for k, o in objects.items() if o["acl"] != "public-read"}, set())
        self.assertEqual(self.spaces.writes()[-1][2], "demo-media/manifest.json")
        manifest = json.loads(objects["manifest.json"]["body"])
        listed = {item["path"]: item for item in manifest["files"]}
        self.assertEqual(set(listed), expected - {"manifest.json"})
        for path, item in listed.items():
            body = objects[path]["body"]
            self.assertEqual((item["size"], item["sha256"]), (len(body), sha(body)), path)
        credits = objects["CREDITS.txt"]["body"].decode()
        for e in (MOVIE, EPISODE, TRACK_A, TRACK_B):
            self.assertIn(e["credit"], credits)
            self.assertIn(e["license"], credits)
        self.assert_rest_of_bucket_private()

        self.spaces.calls.clear()
        code, output = self.publish([MOVIE, EPISODE, TRACK_A, TRACK_B])
        self.assertEqual(code, 0, output)
        self.assertEqual(self.spaces.writes(), [], "a second run with no list changes must upload nothing")

    # Issue #614 acceptance: "A title added to the list appears on the server
    # after the workflow runs and the next sync." Requirement: the droplet
    # "fetches any file that is missing or whose checksum differs, verifies it,
    # and deletes local files the manifest no longer lists", reading
    # `demo-media/manifest.json` "over plain HTTPS from the bucket's public
    # endpoint" with no Spaces keys.
    def test_droplet_follows_what_the_workflow_publishes_using_only_anonymous_reads(self):
        self.assertEqual(self.publish([MOVIE, EPISODE, TRACK_A])[0], 0)
        downloaded, removed = self.droplet_sync()
        published = {path: obj["body"] for path, obj in self.demo_objects().items() if path != "manifest.json"}
        self.assertEqual(self.library_tree(), published)
        self.assertEqual(removed, [])

        # A title is added by PR, published, then the next sync picks it up.
        self.assertEqual(self.publish([MOVIE, EPISODE, TRACK_A, TRACK_B])[0], 0)
        downloaded, removed = self.droplet_sync()
        self.assertEqual(sorted(downloaded), sorted([TRACK_B["path"], "CREDITS.txt"]))
        self.assertEqual(self.library_tree()[TRACK_B["path"]], b"AAC-M4A:track-b")

        # A title is removed with --prune: gone from the bucket and the manifest,
        # and the droplet deletes its copy at the next sync.
        self.assertEqual(self.publish([MOVIE, EPISODE, TRACK_B, TRACK_C], "--prune")[0], 0)
        self.assertNotIn(TRACK_A["path"], self.demo_objects())
        manifest_paths = {i["path"] for i in json.loads(self.demo_objects()["manifest.json"]["body"])["files"]}
        self.assertNotIn(TRACK_A["path"], manifest_paths)
        downloaded, removed = self.droplet_sync()
        self.assertIn(TRACK_C["path"], downloaded)
        self.assertEqual(removed, [TRACK_A["path"]])
        published = {path: obj["body"] for path, obj in self.demo_objects().items() if path != "manifest.json"}
        self.assertEqual(self.library_tree(), published)
        self.assertEqual(self.spaces.objects[STATE_KEY]["acl"], "private")
        self.assert_rest_of_bucket_private()


if __name__ == "__main__":
    unittest.main()

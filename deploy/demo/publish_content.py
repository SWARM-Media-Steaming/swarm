#!/usr/bin/env python3
"""Publish the public SWARM demo library to the ``swarm-media`` Spaces bucket.

For every title in ``content.yaml`` this downloads the source, refuses it unless
the SHA-256 matches, converts video to H.264/AAC MP4 (1080p or lower, inside
the limits every SWARM TV plays as it is) with ffmpeg, and uploads the result
under ``demo-media/`` with a public-read ACL.
Files that are already published unchanged are skipped, so running it again
only adds new titles. ``demo-media/manifest.json`` is written last. With
``--prune``, objects that are no longer in the list are removed.

Only keys under ``demo-media/`` are ever written, made public or deleted. The
Terraform state and everything else in the bucket stays private.

Configuration comes from the environment (the workflow maps its secrets):
``TF_STATE_BUCKET``, ``TF_STATE_REGION``, ``TF_STATE_ACCESS_KEY_ID`` and
``TF_STATE_SECRET_ACCESS_KEY``. Nothing here prints them.
"""
from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from fractions import Fraction
from pathlib import Path, PurePosixPath
from typing import Callable, Dict, Iterable, List, Optional, Tuple

PREFIX = "demo-media/"
MANIFEST_KEY = PREFIX + "manifest.json"
CREDITS_PATH = "CREDITS.txt"
ARTWORK_DIR = Path(__file__).with_name("artwork")
# The Terraform state lives in this same bucket. It must never be readable.
PRIVATE_PROBE_KEYS = ("swarm/production.tfstate",)

# Where titles may be downloaded from. The SHA-256 in content.yaml is the real
# protection; this keeps a typo or a bad pull request from fetching from
# anywhere else.
ALLOWED_SOURCE_HOSTS = (
    "download.blender.org",
    "durian.blender.org",
    "mango.blender.org",
    "archive.org",
    "incompetech.com",
    "freemusicarchive.org",
    "files.freemusicarchive.org",
    "musopen.org",
)

MEDIA_TYPES = ("movie", "episode", "music")
VIDEO_EXTENSIONS = (".mp4",)
# TVs play songs without conversion only from an MP4 container, not from .mp3.
AUDIO_EXTENSIONS = (".m4a",)
SUBTITLE_EXTENSIONS = (".srt",)
ARTWORK_EXTENSIONS = (".jpg",)
CONTENT_TYPES = {
    ".mp4": "video/mp4",
    ".m4a": "audio/mp4",
    ".srt": "application/x-subrip",
    ".jpg": "image/jpeg",
    ".txt": "text/plain; charset=utf-8",
    ".json": "application/json",
}

MAX_DOWNLOAD_BYTES = 4 * 1024**3
MAX_SUBTITLE_BYTES = 2 * 1024**2
MAX_ARTWORK_BYTES = 2 * 1024**2
MAX_PATH_LENGTH = 240
MAX_ENTRIES = 500

# Bump when the ffmpeg settings below change so every video is encoded again.
VIDEO_RECIPE = "mp4-h264-aac-1080p-v3"
AUDIO_RECIPE = "m4a-aac-192k-v1"
COPY_RECIPE = "copy-v1"

# What every SWARM TV plays as it is. The server streams a file unchanged only
# when it fits the TV's capability profile (fire_tv_baseline in
# crates/swarm-core/src/capability.rs and the Roku client's Capability.bs) and
# passes direct_compatible and direct_peak_bps in
# crates/swarm-media/src/transcode.rs. Anything outside these limits would be
# transcoded on the demo server, so the publisher converts it here instead.
MAX_WIDTH = 1920
MAX_HEIGHT = 1080
MAX_H264_LEVEL = 42  # the TVs' "h264:high@4.2"
H264_PROFILES = ("Baseline", "Constrained Baseline", "Main", "High")
# Fire TV's limit, the lower of the two. The server weighs a file at 5/4 of its
# average bitrate against it.
TV_MAX_BITRATE = 12_000_000
DIRECT_PLAY_HEADROOM = Fraction(5, 4)
# Encoded video: High profile at level 4.1, capped well inside TV_MAX_BITRATE.
ENCODE_LEVEL = "4.1"
ENCODE_MAXRATE = "8M"
ENCODE_BUFSIZE = "16M"

SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
ID_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,63}$")
ARTWORK_FILE_RE = re.compile(r"^[a-z0-9][a-z0-9-]*\.jpg$")
BUCKET_RE = re.compile(r"^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$")
REGION_RE = re.compile(r"^[a-z]{3}[0-9]+$")


class PublishError(Exception):
    """A problem the person running the publish can fix. Printed, not traced."""


class ChecksumMismatch(PublishError):
    pass


# --------------------------------------------------------------------------
# The content list


@dataclasses.dataclass(frozen=True)
class Subtitle:
    source_url: str
    sha256: str
    path: str


@dataclasses.dataclass(frozen=True)
class Artwork:
    file: str  # a picture in deploy/demo/artwork/
    path: str


@dataclasses.dataclass(frozen=True)
class Entry:
    id: str
    media_type: str
    title: str
    source_url: str
    sha256: str
    license: str
    license_url: str
    credit: str
    path: str
    subtitles: tuple = ()
    artwork: tuple = ()


def validate_library_path(path: object, extensions: Iterable[str], what: str) -> str:
    """A relative, normalised POSIX path that cannot leave ``demo-media/``."""
    if not isinstance(path, str) or not path:
        raise PublishError(f"{what}: the library path is missing")
    if len(path) > MAX_PATH_LENGTH:
        raise PublishError(f"{what}: the library path is too long")
    if path.startswith("/") or "\\" in path or any(ord(ch) < 32 or ord(ch) == 127 for ch in path):
        raise PublishError(f"{what}: {path!r} is not a plain relative library path")
    parts = path.split("/")
    for part in parts:
        if part in ("", ".", "..") or part != part.strip() or part.endswith("."):
            raise PublishError(f"{what}: {path!r} has an unsafe folder or file name")
    if PurePosixPath(path).suffix.lower() not in tuple(extensions):
        raise PublishError(f"{what}: {path!r} must end in {' or '.join(extensions)}")
    if path in (CREDITS_PATH, "manifest.json"):
        raise PublishError(f"{what}: {path!r} is reserved")
    if len(parts) < 2:
        raise PublishError(f"{what}: {path!r} must sit inside a library folder such as Movies/")
    return path


def _artwork_names(media_type: str, path: str) -> Dict[str, str]:
    """Where the server looks for a title's pictures: an images/ folder next to
    the file, with the names its own scraper uses (scrape/artwork.rs)."""
    folder, _, name = path.rpartition("/")
    if media_type == "music":
        return {"cover": f"{folder}/images/album-cover.jpg", "artist": f"{folder}/images/artist-photo.jpg"}
    stem = "".join(ch if ch.isalnum() or ch in " -_()" else "_" for ch in PurePosixPath(name).stem).strip()
    names = {kind: f"{folder}/images/{stem}-tmdb-{kind}.jpg" for kind in ("poster", "backdrop")}
    if media_type == "episode":
        names["season-poster"] = f"{folder}/images/{stem}-tmdb-season-poster.jpg"
    return names


def parse_artwork(raw: object, media_type: str, path: str, what: str) -> tuple:
    if raw is None:
        return ()
    names = _artwork_names(media_type, path)
    if not isinstance(raw, dict) or not set(raw) <= set(names):
        raise PublishError(f"{what}: artwork may only set {', '.join(sorted(names))}")
    artwork = []
    for kind, file in sorted(raw.items()):
        if not isinstance(file, str) or not ARTWORK_FILE_RE.match(file):
            raise PublishError(f"{what}: artwork {kind} must name a .jpg in deploy/demo/artwork/")
        artwork.append(Artwork(file=file, path=validate_library_path(names[kind], ARTWORK_EXTENSIONS, what)))
    return tuple(artwork)


def validate_source_url(url: object, what: str) -> str:
    if not isinstance(url, str):
        raise PublishError(f"{what}: source_url is missing")
    parsed = urllib.parse.urlsplit(url)
    host = (parsed.hostname or "").lower()
    if parsed.scheme != "https" or not host or parsed.username or parsed.password:
        raise PublishError(f"{what}: source_url must be a plain https link")
    if not any(host == allowed or host.endswith("." + allowed) for allowed in ALLOWED_SOURCE_HOSTS):
        raise PublishError(
            f"{what}: {host} is not an approved source. Approved hosts: {', '.join(ALLOWED_SOURCE_HOSTS)}"
        )
    return url


def _text(raw: dict, field: str, what: str) -> str:
    value = raw.get(field)
    if not isinstance(value, str) or not value.strip():
        raise PublishError(f"{what}: {field} is required")
    return value.strip()


def _sha(raw: dict, what: str) -> str:
    value = str(raw.get("sha256", "")).strip().lower()
    if not SHA256_RE.match(value):
        raise PublishError(f"{what}: sha256 must be 64 hex characters")
    return value


def parse_content(document: object) -> List[Entry]:
    if not isinstance(document, dict) or document.get("version") != 1:
        raise PublishError("content.yaml: expected 'version: 1' and an 'entries' list")
    raw_entries = document.get("entries")
    if not isinstance(raw_entries, list) or not raw_entries:
        raise PublishError("content.yaml: 'entries' must list at least one title")
    if len(raw_entries) > MAX_ENTRIES:
        raise PublishError(f"content.yaml: more than {MAX_ENTRIES} titles")
    entries: List[Entry] = []
    ids = set()
    paths = set()
    for index, raw in enumerate(raw_entries, 1):
        if not isinstance(raw, dict):
            raise PublishError(f"content.yaml: entry {index} is not a mapping")
        entry_id = str(raw.get("id", ""))
        what = f"entry {entry_id or index}"
        if not ID_RE.match(entry_id):
            raise PublishError(f"{what}: id must be lowercase letters, digits and dashes")
        if entry_id in ids:
            raise PublishError(f"{what}: duplicate id")
        ids.add(entry_id)
        media_type = raw.get("media_type")
        if media_type not in MEDIA_TYPES:
            raise PublishError(f"{what}: media_type must be one of {', '.join(MEDIA_TYPES)}")
        extensions = AUDIO_EXTENSIONS if media_type == "music" else VIDEO_EXTENSIONS
        subtitles = raw.get("subtitles") or []
        if not isinstance(subtitles, list):
            raise PublishError(f"{what}: subtitles must be a list")
        if subtitles and media_type == "music":
            raise PublishError(f"{what}: music has no subtitles")
        parsed_subs = []
        for number, raw_sub in enumerate(subtitles, 1):
            sub_what = f"{what} subtitle {number}"
            if not isinstance(raw_sub, dict):
                raise PublishError(f"{sub_what}: not a mapping")
            parsed_subs.append(
                Subtitle(
                    source_url=validate_source_url(raw_sub.get("source_url"), sub_what),
                    sha256=_sha(raw_sub, sub_what),
                    path=validate_library_path(raw_sub.get("path"), SUBTITLE_EXTENSIONS, sub_what),
                )
            )
        license_url = _text(raw, "license_url", what)
        if urllib.parse.urlsplit(license_url).scheme != "https":
            raise PublishError(f"{what}: license_url must be an https link")
        entry = Entry(
            id=entry_id,
            media_type=media_type,
            title=_text(raw, "title", what),
            source_url=validate_source_url(raw.get("source_url"), what),
            sha256=_sha(raw, what),
            license=_text(raw, "license", what),
            license_url=license_url,
            credit=_text(raw, "credit", what),
            path=validate_library_path(raw.get("path"), extensions, what),
            subtitles=tuple(parsed_subs),
        )
        entry = dataclasses.replace(entry, artwork=parse_artwork(raw.get("artwork"), media_type, entry.path, what))
        for path in [entry.path] + [item.path for item in entry.subtitles + entry.artwork]:
            folded = path.lower()
            if folded in paths:
                raise PublishError(f"{what}: library path {path!r} is used twice")
            paths.add(folded)
        entries.append(entry)
    return entries


def load_content(path: Path) -> List[Entry]:
    try:
        import yaml
    except ImportError as exc:  # pragma: no cover - environment problem
        raise PublishError("PyYAML is not installed. Run: pip install -r deploy/demo/requirements.txt") from exc
    try:
        document = yaml.safe_load(Path(path).read_text(encoding="utf-8"))
    except (OSError, yaml.YAMLError) as exc:
        raise PublishError(f"Cannot read {path}: {exc}") from exc
    return parse_content(document)


# --------------------------------------------------------------------------
# Credits and manifest


def build_credits(entries: List[Entry]) -> str:
    """CREDITS.txt: the attribution CC-BY requires, from the list's own fields."""
    lines = [
        "SWARM demo library: credits and licences",
        "",
        "Everything here is public domain or openly licensed. Video was converted",
        "to H.264/AAC MP4 (1080p or lower) and music to AAC, so the demo server",
        "never has to transcode. No other changes were made. Subtitle files are",
        "unchanged.",
        "",
    ]
    for entry in sorted(entries, key=lambda e: e.path.lower()):
        lines += [
            entry.title,
            f"  Credit:  {entry.credit}",
            f"  Licence: {entry.license} ({entry.license_url})",
            f"  Source:  {entry.source_url}",
            f"  File:    {entry.path}",
        ]
        for sub in entry.subtitles:
            lines.append(f"  Subtitles: {sub.path} (same credit and licence)")
        for art in entry.artwork:
            made = "made for this demo" if entry.media_type == "music" else "cropped from a frame of this title; title text added to posters"
            lines.append(f"  Artwork: {art.path} ({made})")
        lines.append("")
    return "\n".join(lines)


def build_manifest(files: Dict[str, dict]) -> bytes:
    """Deterministic, so an unchanged library writes byte-identical JSON."""
    listing = [
        {"path": path, "size": files[path]["size"], "sha256": files[path]["sha256"]}
        for path in sorted(files)
    ]
    return (json.dumps({"version": 1, "files": listing}, indent=2, sort_keys=True) + "\n").encode("utf-8")


# --------------------------------------------------------------------------
# Storage


@dataclasses.dataclass
class ObjectInfo:
    size: int
    metadata: Dict[str, str]


class GuardedStorage:
    """Refuses any key outside ``demo-media/`` before it reaches the bucket."""

    def __init__(self, inner):
        self._inner = inner

    @staticmethod
    def _check(key: str) -> str:
        parts = key.split("/")
        if (
            not key.startswith(PREFIX)
            or len(key) == len(PREFIX)
            or any(part in ("", ".", "..") for part in parts)
            or "\\" in key
        ):
            raise PublishError(f"Refusing to touch {key!r}: only keys under {PREFIX} may be published")
        return key

    def head(self, key: str) -> Optional[ObjectInfo]:
        return self._inner.head(self._check(key))

    def get_bytes(self, key: str) -> Optional[bytes]:
        return self._inner.get_bytes(self._check(key))

    def put_file(self, key: str, path: Path, metadata: Dict[str, str], content_type: str) -> None:
        self._inner.put_file(self._check(key), path, metadata, content_type)

    def put_bytes(self, key: str, data: bytes, metadata: Dict[str, str], content_type: str) -> None:
        self._inner.put_bytes(self._check(key), data, metadata, content_type)

    def list_keys(self) -> List[str]:
        return [self._check(key) for key in self._inner.list_keys(PREFIX)]

    def delete(self, key: str) -> None:
        self._inner.delete(self._check(key))


class S3Storage:
    """The real bucket. Every upload is public-read, and only guarded keys reach it."""

    def __init__(self, bucket: str, region: str, key_id: str, secret: str):
        import boto3
        from botocore.config import Config

        self._bucket = bucket
        self._client = boto3.client(
            "s3",
            region_name=region,
            endpoint_url=f"https://{region}.digitaloceanspaces.com",
            aws_access_key_id=key_id,
            aws_secret_access_key=secret,
            config=Config(signature_version="s3v4", retries={"max_attempts": 5, "mode": "standard"}),
        )

    def _missing(self, error) -> bool:
        return error.response.get("Error", {}).get("Code") in ("404", "NoSuchKey", "NotFound")

    def head(self, key: str) -> Optional[ObjectInfo]:
        from botocore.exceptions import ClientError

        try:
            result = self._client.head_object(Bucket=self._bucket, Key=key)
        except ClientError as error:
            if self._missing(error):
                return None
            raise
        return ObjectInfo(size=result["ContentLength"], metadata=dict(result.get("Metadata", {})))

    def get_bytes(self, key: str) -> Optional[bytes]:
        from botocore.exceptions import ClientError

        try:
            return self._client.get_object(Bucket=self._bucket, Key=key)["Body"].read()
        except ClientError as error:
            if self._missing(error):
                return None
            raise

    def put_file(self, key: str, path: Path, metadata: Dict[str, str], content_type: str) -> None:
        self._client.upload_file(
            str(path),
            self._bucket,
            key,
            ExtraArgs={"ACL": "public-read", "Metadata": metadata, "ContentType": content_type},
        )

    def put_bytes(self, key: str, data: bytes, metadata: Dict[str, str], content_type: str) -> None:
        self._client.put_object(
            Bucket=self._bucket, Key=key, Body=data, ACL="public-read", Metadata=metadata, ContentType=content_type
        )

    def list_keys(self, prefix: str) -> List[str]:
        keys: List[str] = []
        for page in self._client.get_paginator("list_objects_v2").paginate(Bucket=self._bucket, Prefix=prefix):
            keys += [item["Key"] for item in page.get("Contents", [])]
        return keys

    def delete(self, key: str) -> None:
        self._client.delete_object(Bucket=self._bucket, Key=key)


# --------------------------------------------------------------------------
# Downloading and converting


class _HttpsOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if urllib.parse.urlsplit(newurl).scheme != "https":
            raise PublishError(f"Refusing a redirect to a non-https address: {newurl}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def download(url: str, destination: Path, expected_sha256: str, max_bytes: int, opener=None) -> int:
    """Stream ``url`` to ``destination``. Refuses a different file. Returns its size."""
    opener = opener or urllib.request.build_opener(_HttpsOnly)
    request = urllib.request.Request(url, headers={"User-Agent": "swarm-demo-publisher"})
    digest = hashlib.sha256()
    size = 0
    try:
        with opener.open(request, timeout=60) as response, open(destination, "wb") as out:
            while True:
                chunk = response.read(1024 * 1024)
                if not chunk:
                    break
                size += len(chunk)
                if size > max_bytes:
                    raise PublishError(f"{url} is larger than the {max_bytes} byte limit")
                digest.update(chunk)
                out.write(chunk)
    except (urllib.error.URLError, OSError) as exc:
        raise PublishError(f"Could not download {url}: {exc}") from exc
    actual = digest.hexdigest()
    if actual != expected_sha256:
        destination.unlink(missing_ok=True)
        raise ChecksumMismatch(
            f"Checksum mismatch for {url}: content.yaml says {expected_sha256} but the download is {actual}. "
            "The file was refused and nothing from it was published. If the source changed on purpose, "
            "check its licence again and record the new checksum."
        )
    return size


def _run(args: List[str], what: str) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(args, check=True, capture_output=True, text=True, timeout=6 * 3600)
    except FileNotFoundError as exc:
        raise PublishError(f"{args[0]} is not installed. {what}") from exc
    except subprocess.CalledProcessError as exc:
        tail = (exc.stderr or "").strip().splitlines()[-5:]
        raise PublishError(f"{args[0]} failed ({what}): {' | '.join(tail)}") from exc
    except subprocess.TimeoutExpired as exc:
        raise PublishError(f"{args[0]} timed out ({what})") from exc


def probe(path: Path, ffprobe: str = "ffprobe") -> dict:
    result = _run(
        [
            ffprobe, "-v", "error", "-protocol_whitelist", "file", "-print_format", "json",
            "-show_streams", "-show_format", str(path),
        ],
        "Install ffmpeg to publish video.",
    )  # fmt: skip
    try:
        return json.loads(result.stdout)
    except ValueError as exc:
        raise PublishError(f"ffprobe gave unreadable output for {path.name}") from exc


def _first(streams: List[dict], kind: str) -> Optional[dict]:
    return next((s for s in streams if s.get("codec_type") == kind), None)


def _number(value: object) -> float:
    """ffprobe reports numbers as numbers or strings, and sometimes "N/A"."""
    try:
        number = float(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return 0.0
    return number if math.isfinite(number) else 0.0


def _sample_aspect(video: dict) -> Fraction:
    """The source's pixel shape. Unknown or implausible values count as square."""
    num, _, den = str(video.get("sample_aspect_ratio") or "").partition(":")
    try:
        ratio = Fraction(int(num), int(den))
    except (ValueError, ZeroDivisionError):
        return Fraction(1)
    return ratio if Fraction(1, 4) <= ratio <= 4 else Fraction(1)


def _level_text(level: float) -> str:
    return f"{int(level) // 10}.{int(level) % 10}" if level > 0 else "unknown"


def fitted_size(width: int, height: int, sample_aspect: Fraction = Fraction(1)) -> Tuple[int, int]:
    """The frame size to encode: square pixels, inside MAX_WIDTH x MAX_HEIGHT
    with the picture's shape kept, never enlarged, and both sides even
    (libx264 needs that for yuv420p; old archive.org TV often has odd sizes).
    """
    if width <= 0 or height <= 0:
        raise PublishError("the source video has no frame size")
    display_width = width * sample_aspect
    scale = min(Fraction(1), MAX_WIDTH / display_width, Fraction(MAX_HEIGHT, height))
    return (
        max(2, math.floor(display_width * scale) // 2 * 2),
        max(2, math.floor(height * scale) // 2 * 2),
    )


def direct_play_bitrate(info: dict) -> Optional[int]:
    """The bitrate the server weighs against a TV's limit before it streams a
    file as it is (direct_peak_bps): the file's average or its streams' own
    bitrates, whichever is higher, plus a quarter. None when it cannot tell.
    """
    file_format = info.get("format") or {}
    size, duration = _number(file_format.get("size")), _number(file_format.get("duration"))
    average = size * 8 / duration if size > 0 and duration > 0 else _number(file_format.get("bit_rate"))
    streams = info.get("streams", [])
    main_streams = (_first(streams, "video"), _first(streams, "audio"))
    own = sum(_number(stream.get("bit_rate")) for stream in main_streams if stream)
    highest = max(average, own)
    return int(highest * DIRECT_PLAY_HEADROOM) if highest > 0 else None


def plays_on_every_tv_as_is(video: dict, info: dict) -> bool:
    """8-bit H.264 that fits every TV's frame, level and bitrate, so the server
    would stream it unchanged and the stream can be copied."""
    bitrate = direct_play_bitrate(info)
    return (
        video.get("codec_name") == "h264"
        and video.get("pix_fmt") == "yuv420p"
        and video.get("profile") in H264_PROFILES
        and 0 < _number(video.get("width")) <= MAX_WIDTH
        and 0 < _number(video.get("height")) <= MAX_HEIGHT
        and 0 < _number(video.get("level")) <= MAX_H264_LEVEL
        and bitrate is not None
        and bitrate <= TV_MAX_BITRATE
    )


def plan_video_args(info: dict) -> List[str]:
    """Copy streams that every TV already plays as they are, encode the rest."""
    streams = info.get("streams", [])
    video = _first(streams, "video")
    audio = _first(streams, "audio")
    if video is None:
        raise PublishError("the source has no video stream")
    args = ["-map", "0:v:0"]
    if audio is not None:
        args += ["-map", "0:a:0"]
    if plays_on_every_tv_as_is(video, info):
        args += ["-c:v", "copy"]
    else:
        width, height = fitted_size(
            int(_number(video.get("width"))), int(_number(video.get("height"))), _sample_aspect(video)
        )
        args += [
            "-c:v", "libx264", "-preset", "medium", "-crf", "21",
            "-maxrate:v", ENCODE_MAXRATE, "-bufsize:v", ENCODE_BUFSIZE,
            "-pix_fmt", "yuv420p", "-profile:v", "high", "-level", ENCODE_LEVEL,
            "-vf", f"scale={width}:{height},setsar=1",
        ]  # fmt: skip
    if audio is not None:
        if audio.get("codec_name") == "aac" and int(_number(audio.get("channels") or 2)) <= 2:
            args += ["-c:a", "copy"]
        else:
            args += ["-c:a", "aac", "-b:a", "160k", "-ac", "2"]
    return args + ["-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1", "-movflags", "+faststart"]


def check_video_output(info: dict) -> None:
    """The converted file must play as it is on every TV, or it is not published."""
    streams = info.get("streams", [])
    video = _first(streams, "video")
    audio = _first(streams, "audio")
    if video is None or video.get("codec_name") != "h264" or video.get("pix_fmt") != "yuv420p":
        raise PublishError("the converted video is not 8-bit H.264")
    width, height = int(_number(video.get("width"))), int(_number(video.get("height")))
    if not (0 < width <= MAX_WIDTH and 0 < height <= MAX_HEIGHT):
        raise PublishError(
            f"the converted video is {width}x{height}, outside the {MAX_WIDTH}x{MAX_HEIGHT} every TV plays as it is"
        )
    level = _number(video.get("level"))
    if not 0 < level <= MAX_H264_LEVEL:
        raise PublishError(
            f"the converted video's H.264 level is {_level_text(level)}, but every TV plays it as it is "
            f"only up to level {_level_text(MAX_H264_LEVEL)}"
        )
    if audio is not None and audio.get("codec_name") != "aac":
        raise PublishError("the converted audio is not AAC")
    bitrate = direct_play_bitrate(info)
    if bitrate is None:
        raise PublishError("ffprobe could not measure the converted video's bitrate")
    if bitrate > TV_MAX_BITRATE:
        raise PublishError(
            f"the converted video counts as {bitrate} bit/s on the server, "
            f"more than the {TV_MAX_BITRATE} bit/s every TV plays as it is"
        )


def convert_video(source: Path, destination: Path, ffmpeg: str = "ffmpeg", ffprobe: str = "ffprobe") -> None:
    info = probe(source, ffprobe)
    command = [
        ffmpeg, "-nostdin", "-y", "-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file",
        "-i", str(source), *plan_video_args(info), "-f", "mp4", str(destination),
    ]  # fmt: skip
    _run(command, "Install ffmpeg to publish video.")
    check_video_output(probe(destination, ffprobe))


def convert_audio(source: Path, destination: Path, ffmpeg: str = "ffmpeg", ffprobe: str = "ffprobe") -> None:
    """Songs become AAC in an MP4 container. The demo server never transcodes,
    and TVs do not play .mp3 files as they are. Embedded pictures are dropped."""
    command = [
        ffmpeg, "-nostdin", "-y", "-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file",
        "-i", str(source), "-map", "0:a:0", "-c:a", "aac", "-b:a", "192k", "-ac", "2",
        "-movflags", "+faststart", "-f", "mp4", str(destination),
    ]  # fmt: skip
    _run(command, "Install ffmpeg to publish music.")
    streams = probe(destination, ffprobe).get("streams", [])
    if [stream.get("codec_name") for stream in streams] != ["aac"]:
        raise PublishError("the converted song is not a single AAC track")


# --------------------------------------------------------------------------
# Publishing


@dataclasses.dataclass
class Result:
    uploaded: List[str] = dataclasses.field(default_factory=list)
    skipped: List[str] = dataclasses.field(default_factory=list)
    deleted: List[str] = dataclasses.field(default_factory=list)
    files: Dict[str, dict] = dataclasses.field(default_factory=dict)


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _content_type(path: str) -> str:
    return CONTENT_TYPES[PurePosixPath(path).suffix.lower()]


def publish(
    entries: List[Entry],
    storage: GuardedStorage,
    workdir: Path,
    *,
    prune: bool = False,
    dry_run: bool = False,
    force: bool = False,
    fetch: Callable[[str, Path, str, int], int] = download,
    convert: Callable[[Path, Path], None] = convert_video,
    convert_music: Callable[[Path, Path], None] = convert_audio,
    artwork_dir: Path = ARTWORK_DIR,
    log: Callable[[str], None] = print,
) -> Result:
    result = Result()

    def publish_file(path: str, url: str, sha256: str, kind: str, limit: int) -> None:
        key = PREFIX + path
        recipe = {"video": VIDEO_RECIPE, "audio": AUDIO_RECIPE}.get(kind, COPY_RECIPE)
        remote = storage.head(key)
        if (
            remote is not None
            and not force
            and remote.metadata.get("source-sha256") == sha256
            and remote.metadata.get("recipe") == recipe
            and SHA256_RE.match(remote.metadata.get("sha256", ""))
        ):
            log(f"unchanged  {path}")
            result.skipped.append(path)
            result.files[path] = {"size": remote.size, "sha256": remote.metadata["sha256"]}
            return
        if dry_run:
            log(f"would upload  {path}")
            result.uploaded.append(path)
            return
        slot = Path(tempfile.mkdtemp(prefix="item-", dir=workdir))
        raw = slot / "source.bin"
        log(f"downloading  {url}")
        fetch(url, raw, sha256, limit)
        output = raw
        if kind in ("video", "audio"):
            output = slot / "converted.mp4"
            log(f"converting  {path}")
            (convert if kind == "video" else convert_music)(raw, output)
        size = output.stat().st_size
        output_sha = _sha256_file(output)
        log(f"uploading  {path} ({size} bytes)")
        storage.put_file(
            key,
            output,
            {"source-sha256": sha256, "recipe": recipe, "sha256": output_sha},
            _content_type(path),
        )
        result.uploaded.append(path)
        result.files[path] = {"size": size, "sha256": output_sha}
        for leftover in slot.iterdir():
            leftover.unlink()
        slot.rmdir()

    def publish_artwork(art: Artwork) -> None:
        source = Path(artwork_dir) / art.file
        try:
            data = source.read_bytes()
        except OSError as exc:
            raise PublishError(f"Cannot read artwork {art.file}: {exc}") from exc
        if not data.startswith(b"\xff\xd8\xff") or len(data) > MAX_ARTWORK_BYTES:
            raise PublishError(f"artwork {art.file} must be a JPEG of at most {MAX_ARTWORK_BYTES} bytes")
        digest = hashlib.sha256(data).hexdigest()
        remote = storage.head(PREFIX + art.path)
        result.files[art.path] = {"size": len(data), "sha256": digest}
        if remote is not None and not force and remote.metadata.get("sha256") == digest:
            log(f"unchanged  {art.path}")
            result.skipped.append(art.path)
            return
        log(f"{'would upload' if dry_run else 'uploading'}  {art.path}")
        if not dry_run:
            storage.put_bytes(
                PREFIX + art.path, data, {"sha256": digest, "recipe": COPY_RECIPE}, _content_type(art.path)
            )
        result.uploaded.append(art.path)

    for entry in entries:
        kind = "audio" if entry.media_type == "music" else "video"
        limit = MAX_DOWNLOAD_BYTES
        publish_file(entry.path, entry.source_url, entry.sha256, kind, limit)
        for art in entry.artwork:
            publish_artwork(art)
        for sub in entry.subtitles:
            publish_file(sub.path, sub.source_url, sub.sha256, "subtitle", MAX_SUBTITLE_BYTES)

    credits = build_credits(entries).encode("utf-8")
    credits_sha = hashlib.sha256(credits).hexdigest()
    credits_remote = storage.head(PREFIX + CREDITS_PATH)
    if (
        credits_remote is not None
        and not force
        and credits_remote.metadata.get("sha256") == credits_sha
    ):
        log(f"unchanged  {CREDITS_PATH}")
        result.skipped.append(CREDITS_PATH)
    elif dry_run:
        log(f"would upload  {CREDITS_PATH}")
        result.uploaded.append(CREDITS_PATH)
    else:
        log(f"uploading  {CREDITS_PATH}")
        storage.put_bytes(
            PREFIX + CREDITS_PATH, credits, {"sha256": credits_sha, "recipe": "credits-v1"}, _content_type(CREDITS_PATH)
        )
        result.uploaded.append(CREDITS_PATH)
    result.files[CREDITS_PATH] = {"size": len(credits), "sha256": credits_sha}

    if dry_run:
        if prune:
            wanted = {PREFIX + path for path in result.files} | {MANIFEST_KEY}
            result.deleted = [key[len(PREFIX):] for key in storage.list_keys() if key not in wanted]
            for path in result.deleted:
                log(f"would delete  {path}")
        return result

    # Written last, so a droplet that syncs mid-run never sees a path whose
    # file has not been uploaded yet.
    manifest = build_manifest(result.files)
    if storage.get_bytes(MANIFEST_KEY) == manifest and not force:
        log("unchanged  manifest.json")
        result.skipped.append("manifest.json")
    else:
        log("uploading  manifest.json")
        storage.put_bytes(MANIFEST_KEY, manifest, {"recipe": "manifest-v1"}, _content_type("manifest.json"))
        result.uploaded.append("manifest.json")

    if prune:
        wanted = {PREFIX + path for path in result.files} | {MANIFEST_KEY}
        for key in storage.list_keys():
            if key not in wanted:
                log(f"deleting  {key[len(PREFIX):]}")
                storage.delete(key)
                result.deleted.append(key[len(PREFIX):])
    return result


# --------------------------------------------------------------------------
# Anonymous check


def public_base_url(bucket: str, region: str) -> str:
    return f"https://{bucket}.{region}.digitaloceanspaces.com"


def _anonymous(url: str, method: str = "GET", opener=None) -> "tuple[int, bytes]":
    opener = opener or urllib.request.build_opener(_HttpsOnly)
    request = urllib.request.Request(url, method=method, headers={"User-Agent": "swarm-demo-publisher"})
    try:
        with opener.open(request, timeout=60) as response:
            return response.status, response.read(4 * 1024 * 1024) if method == "GET" else b""
    except urllib.error.HTTPError as error:
        return error.code, b""
    except (urllib.error.URLError, OSError) as exc:
        raise PublishError(f"Anonymous check could not reach {url}: {exc}") from exc


def verify_anonymous_access(base_url: str, files: Dict[str, dict], expected_manifest: bytes, request=_anonymous) -> None:
    """Everything under demo-media/ is readable without credentials. Nothing else is."""
    status, body = request(f"{base_url}/{MANIFEST_KEY}")
    if status != 200 or body != expected_manifest:
        raise PublishError(f"The published manifest is not publicly readable (anonymous request got {status}).")
    for path in sorted(files):
        quoted = urllib.parse.quote(path)
        status, _ = request(f"{base_url}/{PREFIX}{quoted}", "HEAD")
        if status != 200:
            raise PublishError(f"{path} is not publicly readable (anonymous request got {status}).")
    for key in PRIVATE_PROBE_KEYS:
        status, _ = request(f"{base_url}/{key}", "HEAD")
        if status == 200:
            raise PublishError(f"{key} can be read without credentials. Make it private before publishing anything.")
    status, body = request(f"{base_url}/")
    if status == 200 and b"<ListBucketResult" in body:
        raise PublishError("The bucket listing is public. Make the bucket itself private.")


# --------------------------------------------------------------------------
# Command line


def _annotate_error(message: str) -> None:
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print("::error title=Demo content publish failed::" + message.replace("\n", " "), flush=True)
    print(f"error: {message}", file=sys.stderr, flush=True)


def _storage_from_environment() -> "tuple[S3Storage, str]":
    values = {}
    for name in ("TF_STATE_BUCKET", "TF_STATE_REGION", "TF_STATE_ACCESS_KEY_ID", "TF_STATE_SECRET_ACCESS_KEY"):
        values[name] = os.environ.get(name, "").strip()
        if not values[name]:
            raise PublishError(f"Set {name} (the workflow maps it from the existing Terraform state settings).")
    if not BUCKET_RE.match(values["TF_STATE_BUCKET"]) or not REGION_RE.match(values["TF_STATE_REGION"]):
        raise PublishError("TF_STATE_BUCKET or TF_STATE_REGION is not a valid Spaces name.")
    storage = S3Storage(
        values["TF_STATE_BUCKET"],
        values["TF_STATE_REGION"],
        values["TF_STATE_ACCESS_KEY_ID"],
        values["TF_STATE_SECRET_ACCESS_KEY"],
    )
    return storage, public_base_url(values["TF_STATE_BUCKET"], values["TF_STATE_REGION"])


def main(
    argv: Optional[List[str]] = None,
    storage=None,
    base_url: Optional[str] = None,
    fetch: Callable[[str, Path, str, int], int] = download,
    convert: Callable[[Path, Path], None] = convert_video,
    convert_music: Callable[[Path, Path], None] = convert_audio,
    anonymous=_anonymous,
) -> int:
    parser = argparse.ArgumentParser(description="Publish the SWARM demo library to Spaces.")
    parser.add_argument("--content", default=str(Path(__file__).with_name("content.yaml")))
    parser.add_argument("--prune", action="store_true", help="remove published files that are no longer listed")
    parser.add_argument("--dry-run", action="store_true", help="show what would change without uploading")
    parser.add_argument("--force", action="store_true", help="upload everything again, even unchanged files")
    parser.add_argument("--skip-verify", action="store_true", help="skip the anonymous access check")
    args = parser.parse_args(argv)
    try:
        entries = load_content(Path(args.content))
        if storage is None:
            storage, base_url = _storage_from_environment()
        guarded = GuardedStorage(storage)
        with tempfile.TemporaryDirectory(prefix="swarm-demo-") as workdir:
            result = publish(
                entries,
                guarded,
                Path(workdir),
                prune=args.prune,
                dry_run=args.dry_run,
                force=args.force,
                fetch=fetch,
                convert=convert,
                convert_music=convert_music,
            )
        print(
            f"Done: {len(result.uploaded)} uploaded, {len(result.skipped)} unchanged, {len(result.deleted)} removed."
        )
        if not args.dry_run and not args.skip_verify and base_url:
            verify_anonymous_access(base_url, result.files, build_manifest(result.files), anonymous)
            print("Anonymous check passed: demo-media/ is public and the state is private.")
    except PublishError as error:
        _annotate_error(str(error))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

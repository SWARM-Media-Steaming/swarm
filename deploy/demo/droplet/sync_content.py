#!/usr/bin/env python3
"""Keep the demo server's library equal to the published demo manifest.

Runs on the demo droplet at boot and then hourly. It reads
``<base>/manifest.json`` over plain HTTPS from the bucket's public endpoint,
downloads any file that is missing or whose SHA-256 differs, verifies it before
it appears in the library, and deletes local files the manifest no longer
lists. The server's normal library scan picks the changes up.

The droplet holds no Spaces keys. Everything it reads is public. If the
manifest cannot be fetched or is invalid, nothing is changed or deleted.
Standard library only.
"""
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request

MAX_MANIFEST_BYTES = 5 * 1024 * 1024
MAX_FILES = 2000
MAX_FILE_BYTES = 8 * 1024**3
ALLOWED_EXTENSIONS = (".mp4", ".mp3", ".m4a", ".srt", ".jpg", ".txt")
MIN_FREE_BYTES = 1024**3
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


class SyncError(Exception):
    pass


class _HttpsOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if urllib.parse.urlsplit(newurl).scheme != "https":
            raise SyncError("refusing a redirect to a non-https address")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _open(url):
    if urllib.parse.urlsplit(url).scheme != "https":
        raise SyncError("the content address must be https")
    opener = urllib.request.build_opener(_HttpsOnly)
    return opener.open(urllib.request.Request(url, headers={"User-Agent": "swarm-demo-sync"}), timeout=60)


def safe_relative_path(path):
    if not isinstance(path, str) or not path or len(path) > 400:
        raise SyncError("manifest has a bad path")
    if path.startswith("/") or "\\" in path or any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise SyncError(f"manifest path {path!r} is not a plain relative path")
    if any(part in ("", ".", "..") for part in path.split("/")):
        raise SyncError(f"manifest path {path!r} is not a plain relative path")
    if not path.lower().endswith(ALLOWED_EXTENSIONS):
        raise SyncError(f"manifest path {path!r} has an unexpected file type")
    return path


def parse_manifest(raw):
    try:
        document = json.loads(raw)
    except ValueError as exc:
        raise SyncError("manifest is not valid JSON") from exc
    files = document.get("files") if isinstance(document, dict) and document.get("version") == 1 else None
    if not isinstance(files, list) or not files:
        raise SyncError("manifest has no files; keeping the library as it is")
    if len(files) > MAX_FILES:
        raise SyncError("manifest lists too many files")
    result = {}
    for item in files:
        if not isinstance(item, dict):
            raise SyncError("manifest has a bad entry")
        path = safe_relative_path(item.get("path"))
        size, digest = item.get("size"), item.get("sha256")
        if not isinstance(size, int) or isinstance(size, bool) or not 0 <= size <= MAX_FILE_BYTES:
            raise SyncError(f"manifest has a bad size for {path!r}")
        if not isinstance(digest, str) or not SHA256_RE.match(digest):
            raise SyncError(f"manifest has a bad checksum for {path!r}")
        if path in result:
            raise SyncError(f"manifest lists {path!r} twice")
        result[path] = {"size": size, "sha256": digest}
    return result


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _is_current(dest, expected):
    if os.path.islink(dest) or not os.path.isfile(dest):
        return False
    return os.path.getsize(dest) == expected["size"] and sha256_file(dest) == expected["sha256"]


def _fetch(url, temp_dir, expected):
    handle, temp_path = tempfile.mkstemp(dir=temp_dir, prefix="download-")
    digest = hashlib.sha256()
    size = 0
    try:
        with os.fdopen(handle, "wb") as out, _open(url) as response:
            while True:
                chunk = response.read(1024 * 1024)
                if not chunk:
                    break
                size += len(chunk)
                if size > expected["size"]:
                    raise SyncError(f"{url} is larger than the manifest says")
                digest.update(chunk)
                out.write(chunk)
        if size != expected["size"] or digest.hexdigest() != expected["sha256"]:
            raise SyncError(f"{url} does not match the manifest checksum; keeping what is there")
        return temp_path
    except BaseException:
        if os.path.exists(temp_path):
            os.unlink(temp_path)
        raise


def _inside(root, path):
    return os.path.commonpath([os.path.realpath(root), os.path.realpath(path)]) == os.path.realpath(root)


def _remove_unlisted(library, wanted):
    removed = []
    for folder, directories, names in os.walk(library, topdown=False, followlinks=False):
        for name in names:
            full = os.path.join(folder, name)
            relative = os.path.relpath(full, library).replace(os.sep, "/")
            if relative not in wanted:
                os.unlink(full)
                removed.append(relative)
        for name in directories:
            full = os.path.join(folder, name)
            if os.path.islink(full):
                os.unlink(full)
            elif not os.listdir(full):
                os.rmdir(full)
    return removed


def sync(base_url, library, temp_dir, log=print):
    """Returns (downloaded, removed) path lists. Raises SyncError and changes nothing on a bad manifest."""
    base = base_url.rstrip("/")
    try:
        with _open(base + "/manifest.json") as response:
            raw = response.read(MAX_MANIFEST_BYTES + 1)
    except (urllib.error.URLError, OSError) as exc:
        raise SyncError(f"could not fetch the manifest: {exc}") from exc
    if len(raw) > MAX_MANIFEST_BYTES:
        raise SyncError("manifest is too large")
    manifest = parse_manifest(raw)

    os.makedirs(library, exist_ok=True)
    os.makedirs(temp_dir, exist_ok=True)
    downloaded = []
    stale = {path: meta for path, meta in manifest.items() if not _is_current(os.path.join(library, path), meta)}
    if stale and shutil.disk_usage(library).free < sum(m["size"] for m in stale.values()) + MIN_FREE_BYTES:
        raise SyncError("not enough free disk space for the new files")
    for path, meta in sorted(stale.items()):
        dest = os.path.join(library, *path.split("/"))
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        if not _inside(library, os.path.dirname(dest)):
            raise SyncError(f"{path!r} would leave the library")
        if os.path.islink(dest):
            os.unlink(dest)
        if os.path.isdir(dest):
            raise SyncError(f"{path!r} collides with a folder")
        log(f"downloading {path}")
        temp_path = _fetch(f"{base}/{urllib.parse.quote(path)}", temp_dir, meta)
        os.chmod(temp_path, 0o644)
        os.replace(temp_path, dest)
        downloaded.append(path)
    removed = _remove_unlisted(library, set(manifest))
    for path in removed:
        log(f"removed {path}")
    return downloaded, removed


def main(argv=None):
    base_url = os.environ.get("SWARM_DEMO_CONTENT_URL", "")
    library = os.environ.get("SWARM_DEMO_LIBRARY", "/var/lib/swarm-demo/library")
    temp_dir = os.environ.get("SWARM_DEMO_SYNC_TEMP", "/var/lib/swarm-demo/sync-tmp")
    if not base_url:
        print("SWARM_DEMO_CONTENT_URL is not set", file=sys.stderr)
        return 2
    try:
        downloaded, removed = sync(base_url, library, temp_dir)
    except SyncError as error:
        print(f"demo content sync failed: {error}", file=sys.stderr)
        return 1
    print(f"demo content sync done: {len(downloaded)} downloaded, {len(removed)} removed")
    return 0


if __name__ == "__main__":
    sys.exit(main())

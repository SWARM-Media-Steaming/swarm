#!/usr/bin/env bash
# Publish the demo library from deploy/demo/content.yaml to the swarm-media
# Spaces bucket under demo-media/. See deploy/demo/README.md.
#
#   TF_STATE_BUCKET, TF_STATE_REGION, TF_STATE_ACCESS_KEY_ID and
#   TF_STATE_SECRET_ACCESS_KEY must be set (the workflow maps them).
#   ./publish-content.sh [--prune] [--dry-run] [--force] [--content FILE]
#
# Needs ffmpeg, ffprobe, and `pip install -r requirements.txt`.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 -I "$here/publish_content.py" "$@"

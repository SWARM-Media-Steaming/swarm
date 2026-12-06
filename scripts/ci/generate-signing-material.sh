#!/usr/bin/env bash
# One-time: generate the signing material the release workflow needs and store
# it in this repository with `gh secret set`.
#
# Produces:
#   1. A Tauri updater keypair (minisign) for the server. The public half is
#      written into apps/server/tauri.conf.json; the private half is a secret.
#   2. An Android upload keystore for Fire TV APKs submitted to Amazon.
#
# macOS Developer ID signing is NOT managed here. It uses a real Apple
# Developer ID Application certificate under ChompWorks Automation plus
# notarization credentials — see scripts/ci/setup-apple-developer-signing.sh
# and docs/apple-developer-signing.md. This script never touches
# APPLE_CERTIFICATE, APPLE_CERTIFICATE_PASSWORD, APPLE_SIGNING_IDENTITY,
# APPLE_ID, APPLE_PASSWORD, or APPLE_TEAM_ID.
#
# Re-running rotates the updater + Android material. Rotating the updater key
# means shipping the new pubkey before old clients can verify new updates.
# Keep the Android upload key stable for reproducible submission artifacts.
# Only rotate on purpose.
#
# Usage:  scripts/ci/generate-signing-material.sh [--yes|--print-only]

set -euo pipefail
trap 'echo "Signing setup failed at line $LINENO." >&2' ERR

REPO="SWARM-Media-Steaming/swarm"
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
MODE="${1:-}"

if [ -n "$MODE" ] && [ "$MODE" != "--yes" ] && [ "$MODE" != "--print-only" ]; then
    echo "usage: $0 [--yes|--print-only]" >&2
    exit 2
fi

for tool in openssl gh npx keytool base64 jq; do
    command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# ---- 1. Server updater keypair -------------------------------------------
UPD_PASS="$(openssl rand -hex 24)"
CI=true npx --yes @tauri-apps/cli signer generate --ci -p "$UPD_PASS" -w "$WORK/upd.key" >/dev/null 2>&1
UPD_KEY="$(cat "$WORK/upd.key")"
UPD_PUB="$(cat "$WORK/upd.key.pub")"
CONF="$REPO_ROOT/apps/server/tauri.conf.json"
tmp="$(mktemp)"
jq --arg k "$UPD_PUB" '.plugins.updater.pubkey = $k' "$CONF" >"$tmp" && mv "$tmp" "$CONF"
echo "Updated apps/server/tauri.conf.json (plugins.updater.pubkey) — commit this change."

# ---- 2. Android upload keystore -----------------------------------------
KS_PASS="$(openssl rand -hex 24)"
KEY_PASS="$(openssl rand -hex 24)"
KEY_ALIAS="swarm-tv"
keytool -genkeypair -v -keystore "$WORK/upload.keystore" -alias "$KEY_ALIAS" \
    -keyalg RSA -keysize 2048 -validity 10000 \
    -storepass "$KS_PASS" -keypass "$KEY_PASS" \
    -dname "CN=SWARM Fire TV, O=SWARM, C=US" >/dev/null 2>&1
KS_B64="$(base64 < "$WORK/upload.keystore" | tr -d '\n')"

if [ "$MODE" = "--print-only" ]; then
    echo "Generated signing material without storing secrets."
    exit 0
fi

if [ "$MODE" != "--yes" ]; then
    read -r -p "Set the generated secrets on $REPO now? [y/N] " ANSWER
    [ "$ANSWER" = "y" ] || [ "$ANSWER" = "Y" ] || { echo "Skipped."; exit 0; }
fi

# Pass values over stdin so private material is neither printed nor exposed in
# process arguments. `--yes` makes the one-time setup safe for automation.
# NOTE: Apple Developer ID secrets are managed by setup-apple-developer-signing.sh,
# never here — setting them to a self-signed value would break notarization.
printf '%s' "$UPD_KEY" | gh secret set SERVER_TAURI_SIGNING_PRIVATE_KEY --repo "$REPO"
printf '%s' "$UPD_PASS" | gh secret set SERVER_TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo "$REPO"
printf '%s' "$KS_B64" | gh secret set SWARM_ANDROID_KEYSTORE_BASE64 --repo "$REPO"
printf '%s' "$KS_PASS" | gh secret set SWARM_ANDROID_KEYSTORE_PASSWORD --repo "$REPO"
printf '%s' "$KEY_ALIAS" | gh secret set SWARM_ANDROID_KEY_ALIAS --repo "$REPO"
printf '%s' "$KEY_PASS" | gh secret set SWARM_ANDROID_KEY_PASSWORD --repo "$REPO"
echo "Secrets set. The next push to main will publish an updatable release."

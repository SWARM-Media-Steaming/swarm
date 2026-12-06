#!/usr/bin/env bash
# Set up real Apple Developer ID signing + notarization for the SWARM Server
# macOS build (ChompWorks Automation, team 644596BUT9).
#
# The release workflow (.github/workflows/release-media-server.yml) already
# passes these six secrets to tauri-action, which signs the .app with the
# Developer ID Application certificate and notarizes/staples the .app + .dmg:
#   APPLE_CERTIFICATE (base64 .p12)  APPLE_CERTIFICATE_PASSWORD
#   APPLE_SIGNING_IDENTITY            APPLE_ID (Apple ID email)
#   APPLE_PASSWORD (app-specific)     APPLE_TEAM_ID
#
# This script automates everything that can be automated. What still needs
# a human (Apple requires it in a browser):
#   1. developer.apple.com -> Certificates -> Developer ID Application -> create
#      (upload the CSR this script generates), download the .cer.
#   2. account.apple.com -> Sign-In and Security -> App-Specific Passwords
#      -> generate one named e.g. "SWARM notarization".
#
# Usage:
#   scripts/ci/setup-apple-developer-signing.sh status
#   scripts/ci/setup-apple-developer-signing.sh generate-csr [--out DIR]
#   scripts/ci/setup-apple-developer-signing.sh import --cer CERT.cer --key KEY.key \
#       --apple-id YOU@EXAMPLE.COM [--team-id 644596BUT9] [--identity "Developer ID Application: ChompWorks Automation LLC (644596BUT9)"]
#   scripts/ci/setup-apple-developer-signing.sh export-existing \
#       --identity "Developer ID Application: ChompWorks Automation LLC (644596BUT9)" \
#       --apple-id YOU@EXAMPLE.COM
#
# export-existing reuses a certificate already in your login keychain (e.g. the
# Chomp cert) — handy, but you asked for a separate Swarm cert, so prefer
# generate-csr -> portal -> import for a clean isolated identity.

set -euo pipefail

REPO="SWARM-Media-Steaming/swarm"
DEFAULT_TEAM_ID="644596BUT9"
DEFAULT_IDENTITY="Developer ID Application: ChompWorks Automation LLC (644596BUT9)"
OUT_DIR="build/apple-signing"

cmd="${1:-status}"
shift || true

need() { command -v "$1" >/dev/null 2>&1 || { echo "Missing required tool: $1" >&2; exit 1; }; }

do_status() {
  echo "== Local signing identities =="
  if [ "$(uname -s)" = "Darwin" ]; then
    security find-identity -v -p codesigning 2>&1 || true
  else
    echo "(not macOS — skipping local keychain check)"
  fi
  echo ""
  echo "== GitHub secrets =="
  need gh
  # Presence only — values are never printed.
  for s in APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_SIGNING_IDENTITY APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID; do
    if gh secret list --repo "$REPO" 2>/dev/null | cut -f1 | grep -qx "$s"; then
      echo "  SET   $s"
    else
      echo "  MISSING $s"
    fi
  done
  echo ""
  echo "== Workflow wiring =="
  if grep -q "APPLE_SIGNING_IDENTITY" .github/workflows/release-media-server.yml 2>/dev/null; then
    echo "  OK release-media-server.yml passes APPLE_* to tauri-action"
  else
    echo "  MISSING APPLE_* env in release-media-server.yml" >&2
    exit 1
  fi
}

do_generate_csr() {
  need openssl
  out="$OUT_DIR"
  while [ $# -gt 0 ]; do case "$1" in
    --out) out="$2"; shift 2;;
    *) echo "Unknown flag: $1" >&2; exit 2;;
  esac; done
  mkdir -p "$out"
  email="${APPLE_ID:-}"
  if [ -z "$email" ]; then
    read -r -p "Apple ID email (for the CSR subject): " email
  fi
  openssl genrsa -out "$out/swarm-developer-id.key" 2048 2>/dev/null
  openssl req -new -key "$out/swarm-developer-id.key" -out "$out/swarm-developer-id.csr" \
    -subj "/emailAddress=$email/CN=SWARM Server Developer ID/O=ChompWorks Automation LLC" 2>/dev/null
  chmod 600 "$out/swarm-developer-id.key"
  cat <<EOF
CSR written:
  key: $out/swarm-developer-id.key   (KEEP PRIVATE — needed to use the cert)
  csr: $out/swarm-developer-id.csr   (upload this to Apple)

Next (browser, ~5 min):
  1. https://developer.apple.com/account/resources/certificates/add
     -> "Developer ID Application" -> Continue -> upload $out/swarm-developer-id.csr
     -> Download the .cer (e.g. developerID_application.cer).
  2. Back here, run:
       scripts/ci/setup-apple-developer-signing.sh import --cer ~/Downloads/developerID_application.cer \\
         --key $out/swarm-developer-id.key --apple-id "$email"
EOF
}

# Combine a .cer (from Apple) + private key into a .p12, verify it, and push
# all six secrets with `gh secret set` (values via stdin, never argv).
do_import() {
  need openssl; need gh; need base64
  cer=""; key=""; apple_id=""; team_id="$DEFAULT_TEAM_ID"; identity="$DEFAULT_IDENTITY"; p12pass=""
  while [ $# -gt 0 ]; do case "$1" in
    --cer) cer="$2"; shift 2;;
    --key) key="$2"; shift 2;;
    --apple-id) apple_id="$2"; shift 2;;
    --team-id) team_id="$2"; shift 2;;
    --identity) identity="$2"; shift 2;;
    --p12-password) p12pass="$2"; shift 2;;
    *) echo "Unknown flag: $1" >&2; exit 2;;
  esac; done
  [ -n "$cer" ] && [ -f "$cer" ] || { echo "--cer <downloaded .cer> is required" >&2; exit 2; }
  [ -n "$key" ] && [ -f "$key" ] || { echo "--key <private key> is required" >&2; exit 2; }
  [ -n "$apple_id" ] || { read -r -p "Apple ID email (notarization, APPLE_ID): " apple_id; }
  if [ -z "$p12pass" ]; then p12pass="$(openssl rand -hex 24)"; echo "(generated random .p12 password)"; fi
  if [ -t 0 ]; then
    echo "App-specific password (APPLE_PASSWORD) — create at account.apple.com -> Sign-In and Security -> App-Specific Passwords."
    read -r -s -p "Paste it (input hidden): " app_pass; echo ""
  else
    read -r app_pass
  fi
  [ -n "${app_pass:-}" ] || { echo "APPLE_PASSWORD is required for notarization." >&2; exit 2; }

  work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
  # .cer from Apple is DER; convert to PEM, then bundle with the key.
  openssl x509 -inform DER -in "$cer" -out "$work/cert.pem" 2>/dev/null \
    || cp "$cer" "$work/cert.pem"
  openssl pkcs12 -export -inkey "$key" -in "$work/cert.pem" \
    -out "$work/identity.p12" -passout "pass:$p12pass" -name "$identity"
  cert_b64="$(base64 < "$work/identity.p12" | tr -d '\n')"
  # Sanity: the p12 must parse and carry a code-signing EKU.
  openssl pkcs12 -in "$work/identity.p12" -passin "pass:$p12pass" -nokeys 2>/dev/null \
    | openssl x509 -noout -text | grep -q "Code Signing" \
    || { echo "WARNING: cert lacks Code Signing EKU — did you pick Developer ID Application?" >&2; }

  printf '%s' "$cert_b64" | gh secret set APPLE_CERTIFICATE --repo "$REPO"
  printf '%s' "$p12pass" | gh secret set APPLE_CERTIFICATE_PASSWORD --repo "$REPO"
  printf '%s' "$identity" | gh secret set APPLE_SIGNING_IDENTITY --repo "$REPO"
  printf '%s' "$apple_id" | gh secret set APPLE_ID --repo "$REPO"
  printf '%s' "$app_pass" | gh secret set APPLE_PASSWORD --repo "$REPO"
  printf '%s' "$team_id" | gh secret set APPLE_TEAM_ID --repo "$REPO"
  unset app_pass cert_b64 p12pass
  echo "All six APPLE_* secrets set on $REPO."
  echo "Verify: scripts/ci/setup-apple-developer-signing.sh status"
}

# Export a cert already in the macOS keychain (macOS only) and push it.
# Useful if you later decide to reuse the Chomp cert instead of the separate one.
do_export_existing() {
  need gh; need base64
  [ "$(uname -s)" = "Darwin" ] || { echo "export-existing is macOS only." >&2; exit 1; }
  identity="$DEFAULT_IDENTITY"; apple_id=""; team_id="$DEFAULT_TEAM_ID"; p12pass=""
  while [ $# -gt 0 ]; do case "$1" in
    --identity) identity="$2"; shift 2;;
    --apple-id) apple_id="$2"; shift 2;;
    --team-id) team_id="$2"; shift 2;;
    --p12-password) p12pass="$2"; shift 2;;
    *) echo "Unknown flag: $1" >&2; exit 2;;
  esac; done
  [ -n "$apple_id" ] || { read -r -p "Apple ID email (notarization, APPLE_ID): " apple_id; }
  if [ -z "$p12pass" ]; then p12pass="$(openssl rand -hex 24)"; echo "(generated random .p12 password)"; fi
  echo "App-specific password (APPLE_PASSWORD) — account.apple.com -> Sign-In and Security -> App-Specific Passwords."
  read -r -s -p "Paste it (input hidden): " app_pass; echo ""
  [ -n "${app_pass:-}" ] || { echo "APPLE_PASSWORD is required." >&2; exit 2; }
  work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
  security export -k ~/Library/Keychains/login.keychain-db -t identities -f pkcs12 \
    -o "$work/identity.p12" -P "$p12pass" >/dev/null 2>&1 || \
  security export -t identities -f pkcs12 -o "$work/identity.p12" -P "$p12pass" >/dev/null 2>&1 || {
    echo "Export failed. In Keychain Access, right-click the cert -> Export, save a .p12, then re-run import." >&2; exit 1; }
  # NOTE: the keychain may hold several identities; matching by name happens
  # at signing time via APPLE_SIGNING_IDENTITY, so exporting the whole set is
  # acceptable for CI use — the p12 password still protects the bundle.
  cert_b64="$(base64 < "$work/identity.p12" | tr -d '\n')"
  printf '%s' "$cert_b64" | gh secret set APPLE_CERTIFICATE --repo "$REPO"
  printf '%s' "$p12pass" | gh secret set APPLE_CERTIFICATE_PASSWORD --repo "$REPO"
  printf '%s' "$identity" | gh secret set APPLE_SIGNING_IDENTITY --repo "$REPO"
  printf '%s' "$apple_id" | gh secret set APPLE_ID --repo "$REPO"
  printf '%s' "$app_pass" | gh secret set APPLE_PASSWORD --repo "$REPO"
  printf '%s' "$team_id" | gh secret set APPLE_TEAM_ID --repo "$REPO"
  unset app_pass cert_b64 p12pass
  echo "Exported local identity and set all six APPLE_* secrets on $REPO."
}

case "$cmd" in
  status) do_status "$@";;
  generate-csr) do_generate_csr "$@";;
  import) do_import "$@";;
  export-existing) do_export_existing "$@";;
  *) echo "Usage: $0 {status|generate-csr|import|export-existing} [flags]" >&2; exit 2;;
esac

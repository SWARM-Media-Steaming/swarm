#!/usr/bin/env bash
# Install or update SWARM Server from the latest STABLE GitHub release.
#
# Runs as root on the demo droplet: once at first boot (bootstrap.sh) and daily
# from swarm-demo-update.timer. The release's own latest.json is the same
# manifest the desktop app's updater reads, and GitHub's "latest" never points
# at a beta, so the demo server stays on the stable channel. The package's
# minisign signature is checked against the updater public key before it is
# installed. Only a newer version is installed, never a downgrade.
set -euo pipefail

repo="${SWARM_DEMO_RELEASE_REPO:?SWARM_DEMO_RELEASE_REPO is not set}"
pubkey=/etc/swarm-demo/updater.pub
# The server owns its home. Never read or migrate a version from there.
state_dir=/var/lib/swarm-demo-update
state="$state_dir/installed-version"

# The lock lives in the root-only state folder. A lock in a folder the server's
# account can search would let a compromised server hold it forever, so every
# later run would skip newer stable releases and still exit successfully.
install -d -m 0700 "$state_dir"
exec 9>"$state_dir/install.lock"
flock -n 9 || { echo "another install is running"; exit 0; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 \
  --retry 5 --retry-all-errors --max-time 60 -o "$work/latest.json" \
  "https://github.com/${repo}/releases/latest/download/latest.json"

# Prints: version, package URL, base64 signature. Rejects anything but a plain
# stable x.y.z version and a package hosted on this repository's releases.
read -r version url signature < <(python3 -I - "$work/latest.json" "$repo" <<'PY'
import json, re, sys
manifest = json.load(open(sys.argv[1]))
version = manifest.get("version", "")
entry = manifest.get("platforms", {}).get("linux-x86_64-deb", {})
url, signature = entry.get("url", ""), entry.get("signature", "")
prefix = f"https://github.com/{sys.argv[2]}/releases/download/"
if not re.fullmatch(r"\d+\.\d+\.\d+", version):
    sys.exit(f"latest release {version!r} is not a stable version")
if not url.startswith(prefix) or not url.endswith("_amd64.deb") or re.search(r"\s", url):
    sys.exit("latest release has no .deb package on this repository")
if not re.fullmatch(r"[A-Za-z0-9+/=]+", signature):
    sys.exit("latest release has no package signature")
print(version, url, signature)
PY
)

installed=""
if [[ -f "$state" ]]; then
  installed="$(cat "$state")"
fi
if [[ -n "$installed" ]] && ! dpkg --compare-versions "$version" gt "$installed"; then
  echo "SWARM Server $installed is current (latest stable is $version)"
  exit 0
fi

echo "Installing SWARM Server $version"
curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 \
  --retry 5 --retry-all-errors --max-time 1800 -o "$work/swarm-server.deb" "$url"
printf '%s' "$signature" | base64 -d > "$work/swarm-server.deb.minisig"
minisign -V -p "$pubkey" -x "$work/swarm-server.deb.minisig" -m "$work/swarm-server.deb"

DEBIAN_FRONTEND=noninteractive apt-get install -y "$work/swarm-server.deb"
package="$(dpkg-deb -f "$work/swarm-server.deb" Package)"
# The package also ships command-line tools, so ask for the server by name.
binary="$(dpkg -L "$package" | grep -Fx /usr/bin/swarm-server-app || true)"
[[ -x "$binary" ]] || { echo "could not find the server program in package $package" >&2; exit 1; }
printf '%s\n' "$binary" > /etc/swarm-demo/server-binary

systemctl enable swarm-demo-server.service
systemctl restart swarm-demo-server.service
# Publish the version atomically only after a successful service restart.
printf '%s\n' "$version" > "$state.new"
mv -f "$state.new" "$state"
echo "SWARM Server $version is running"

#!/usr/bin/env bash
# First-boot setup for the demo droplet. Runs once from cloud-init, as root,
# after the packages are installed and the files it needs are written.
# Holds no secrets: the droplet reads public content over HTTPS only.
set -euo pipefail

home=/var/lib/swarm-demo
data="$home/data/app.swarm.server"

getent passwd swarm >/dev/null || useradd --system --home-dir "$home" --create-home --shell /usr/sbin/nologin swarm
install -d -o swarm -g swarm -m 0750 "$home" "$home/library" "$home/sync-tmp" "$home/data" "$home/config" "$home/cache" "$data"

# Seed the server's settings once. The library is the synced demo folder, no
# TMDb key is set (so no copyrighted artwork or metadata is fetched), and
# updates apply automatically on the stable channel.
if [[ ! -e "$data/settings.json" ]]; then
  install -o swarm -g swarm -m 0600 /etc/swarm-demo/settings.seed.json "$data/settings.json"
fi

systemctl daemon-reload
systemctl enable --now swarm-demo-health.service swarm-demo-content-sync.timer swarm-demo-update.timer
systemctl start swarm-demo-content-sync.service || echo "first content sync failed; the timer will retry"

for attempt in 1 2 3 4 5; do
  # The unit supplies the release repository setting and waits for the install.
  if systemctl start swarm-demo-update.service; then
    exit 0
  fi
  echo "SWARM Server install attempt $attempt failed"
  sleep 60
done
echo "SWARM Server is not installed yet; swarm-demo-update.timer will keep trying" >&2

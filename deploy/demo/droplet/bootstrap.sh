#!/usr/bin/env bash
# First-boot setup for the demo droplet. Runs once from cloud-init, as root,
# after the packages are installed and the files it needs are written.
# Holds no secrets: the droplet reads public content over HTTPS only.
set -euo pipefail

home=/var/lib/swarm-demo
getent passwd swarm >/dev/null || useradd --system --home-dir "$home" --create-home --shell /usr/sbin/nologin swarm
install -d -o swarm -g swarm -m 0750 "$home"

# Drop privileges before touching anything inside the server's writable home,
# including on a retry after the account has already run.
runuser -u swarm -- /bin/bash -seu -- "$home" <<'SETUP'
home=$1
data="$home/data/app.swarm.server"
install -d -m 0750 "$home/library" "$home/sync-tmp" "$home/data" "$home/config" "$home/cache" "$data"
# Seed the synced library, automatic updates and no TMDb key only once.
if [[ ! -e "$data/settings.json" ]]; then
  install -m 0600 /etc/swarm-demo/settings.seed.json "$data/settings.json"
fi
SETUP

systemctl daemon-reload
systemctl enable --now swarm-demo-health.service swarm-demo-content-sync.timer swarm-demo-update.timer
systemctl start swarm-demo-content-sync.service || echo "first content sync failed; the timer will retry"

# HTTPS for Roku, only when the droplet was given a name. The package's own
# service would take port 80 from the health answer, so it never runs.
if grep -q reverse_proxy /etc/swarm-demo/Caddyfile; then
  systemctl mask caddy.service
  if DEBIAN_FRONTEND=noninteractive apt-get install -y caddy; then
    systemctl enable --now swarm-demo-https.service
  else
    echo "HTTPS front end is not installed; Roku cannot reach this server" >&2
  fi
fi

for attempt in 1 2 3 4 5; do
  # The unit supplies the release repository setting and waits for the install.
  if systemctl start swarm-demo-update.service; then
    exit 0
  fi
  echo "SWARM Server install attempt $attempt failed"
  sleep 60
done
echo "SWARM Server is not installed yet; swarm-demo-update.timer will keep trying" >&2

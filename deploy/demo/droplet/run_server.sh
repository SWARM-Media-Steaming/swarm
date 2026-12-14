#!/bin/sh
# Starts SWARM Server on a virtual screen. Called by swarm-demo-server.service.
set -eu
binary="$(cat /etc/swarm-demo/server-binary)"
exec xvfb-run --server-num=99 --auth-file=/var/lib/swarm-demo/xauthority \
  --server-args="-screen 0 1280x800x24 -nolisten tcp" \
  dbus-run-session -- "$binary"

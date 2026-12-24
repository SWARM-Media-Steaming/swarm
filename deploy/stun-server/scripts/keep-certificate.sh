#!/usr/bin/env bash
# One-time move of the HTTPS certificate from the old ReadWriteOnce volume into
# the swarm-stun-tls Secret, so the first rolling deploy does not request a new
# one. Does nothing once the Secret exists or on a new installation.
# Usage: keep-certificate.sh <stun-host>
set -euo pipefail
host="$1"

existing="$(kubectl -n swarm get secret swarm-stun-tls --ignore-not-found -o name)"
[[ -z "$existing" ]] || exit 0
deployment="$(kubectl -n swarm get deployment swarm-stun --ignore-not-found -o json)"
[[ -n "$deployment" ]] || exit 0
jq -e '.spec.template.spec.volumes | any(has("persistentVolumeClaim"))' <<<"$deployment" >/dev/null || exit 0

umask 077
private="$(mktemp -d)"
trap 'rm -rf "$private"' EXIT
# Newest certificate for this host, whichever authority issued it. $1 is
# expanded inside the pod, never spliced into its shell.
# shellcheck disable=SC2016
path="$(kubectl -n swarm exec deployment/swarm-stun -c caddy -- \
  sh -c 'find /state/caddy/certificates -name "$1.crt" -exec ls -t {} + | head -n 1' sh "$host")"
if [[ -z "$path" ]]; then
  echo "::error::No certificate found on the running STUN pod. Not replacing it."
  exit 1
fi
kubectl -n swarm exec deployment/swarm-stun -c caddy -- cat "$path" >"$private/tls.crt"
kubectl -n swarm exec deployment/swarm-stun -c caddy -- cat "${path%.crt}.key" >"$private/tls.key"
kubectl -n swarm create secret tls swarm-stun-tls --cert="$private/tls.crt" --key="$private/tls.key"

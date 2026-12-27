#!/usr/bin/env bash
# Prints "true" when SWARM Server, or something it is built from, changed, and
# "false" when only the apps or docs did. Paths given as arguments count too.
#
# The release uses it to decide whether to build installers, and CI to decide
# whether to test the server on a Mac first. Both must use this one list, or a
# server could ship without those tests. Needs full history (fetch-depth: 0).
set -euo pipefail

if [[ "${GITHUB_EVENT_NAME:-}" == pull_request ]]; then
  # The checkout is a merge commit, and its first parent is the target branch.
  before="$(git rev-parse 'HEAD^1')"
else
  # The last published server, not the last push: a server change whose own run
  # failed or was skipped still ships, and is still tested, with the next one.
  published=(--match 'server-v*')
  if [[ "${GITHUB_REF_NAME:-}" == main ]]; then published+=(--exclude '*-beta*'); fi
  before="$(git describe --tags --abbrev=0 "${published[@]}" 'HEAD^' || true)"
fi

if [[ -z "$before" ]]; then
  echo "Nothing to compare with" >&2
  echo true
  exit
fi
echo "Comparing with $before" >&2

changed="$(git diff --name-only "$before" HEAD -- \
  apps/server crates/swarm-core crates/swarm-media crates/swarm-p2p crates/swarm-stun-client crates/swarm-connect \
  Cargo.toml Cargo.lock VERSION .github/workflows/release-media-server.yml \
  'scripts/ci/*release*.mjs' scripts/ci/stamp-media-server-version.mjs "$@")"
if [[ -n "$changed" ]]; then echo true; else echo false; fi

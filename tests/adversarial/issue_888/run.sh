#!/usr/bin/env bash
# Builds a throwaway copy of the workspace with slow_share.rs added to the
# server binary's tests, so private behaviour is exercised without editing
# product files.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../../.." && pwd)
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo/target}"
copy="$CARGO_TARGET_DIR/adversarial-888-src"
rm -rf "$copy"
mkdir -p "$copy"
trap 'rm -rf "$copy"' EXIT
(cd "$repo" && git ls-files -z -co --exclude-standard | tar --null -T - -cf -) | tar -xmf - -C "$copy"
printf '\n#[cfg(test)]\n#[path = "%s"]\nmod adversarial_888;\n' \
  "$copy/tests/adversarial/issue_888/slow_share.rs" >> "$copy/apps/server/src/gui.rs"
cd "$copy"
# A distinct version gives the copy its own artifact hashes, so it never
# overwrites what the real checkout builds in the shared folder.
sed 's/^version = "[^"]*"/version = "0.0.0-adv888"/' Cargo.toml > Cargo.toml.new
mv Cargo.toml.new Cargo.toml
log="$copy/test.log"
cargo test -p swarm-server --bin swarm-server-app -- adversarial_888 2>&1 | tee "$log"
# Fail if the filter collected nothing.
grep -q '^running [1-9]' "$log"

#!/usr/bin/env bash
set -euo pipefail
repo=$(cd "$(dirname "$0")/../../.." && pwd)
[ -d "$repo/apps/server/ui/test/node_modules/jsdom" ] || npm ci --prefix "$repo/apps/server/ui/test"
node --test "$repo/tests/adversarial/issue_888/repair_smb.test.js"

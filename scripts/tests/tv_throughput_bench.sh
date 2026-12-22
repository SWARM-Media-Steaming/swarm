#!/usr/bin/env bash
# Measures network throughput from this computer to one Fire TV (issue #642):
# plain TCP, the TV app's QUIC transport, and QUIC through its loopback proxy,
# with CPU, allocation and garbage collection figures. No media is involved and
# the media server does not need to be running.
#
# Usage:
#   ./scripts/tests/tv_throughput_bench.sh <tv-adb-serial> <this-computer-lan-ip> [segments]
#
# The TV needs ADB debugging on and `adb connect` done already. The optimized
# `uat` app is installed in place, because a debuggable build runs far slower.
# `segments` is the number of 2.5 MB responses per measurement (default 40).
# SWARM_BENCH_PORT overrides the port (default 4600, UDP and TCP).
#
# Run it once with this computer wired and once on Wi-Fi to separate the two.
# Stop any playback on the TV first.
set -euo pipefail

if [ "$#" -lt 2 ]; then
    sed -n '2,17p' "$0" >&2
    exit 2
fi
SERIAL="$1"
HOST="$2"
SEGMENTS="${3:-40}"
PORT="${SWARM_BENCH_PORT:-4600}"
[[ "$HOST" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not an IPv4 address: $HOST" >&2; exit 2; }
[[ "$SEGMENTS" =~ ^[1-9][0-9]*$ ]] || { echo "segments must be a positive number" >&2; exit 2; }
[[ "$PORT" =~ ^[1-9][0-9]*$ ]] || { echo "SWARM_BENCH_PORT must be a positive number" >&2; exit 2; }

ADB="${ADB:-$(command -v adb || echo "$HOME/Library/Android/sdk/platform-tools/adb")}"
export ANDROID_SERIAL="$SERIAL"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CLASS=app.swarm.tv.app.bench.ThroughputBenchmarkInstrumentedTest
RUNNER=app.swarm.tv.test/androidx.test.runner.AndroidJUnitRunner

(cd "$ROOT" && cargo build --release -p swarm-p2p --example throughput_server)
(cd "$ROOT/clients/tv-android" &&
    ./gradlew -PswarmTestBuildType=uat :app:installUat :app:installUatAndroidTest)

FINGERPRINT="$("$ADB" shell am instrument -w -e class "$CLASS" -e swarmBench identity "$RUNNER" </dev/null |
    sed -n 's/.*swarmBenchIdentity=\([0-9a-f]\{64\}\).*/\1/p')"
[ -n "$FINGERPRINT" ] || { echo "the TV did not report its fingerprint" >&2; exit 1; }

SERVER_LOG="$(mktemp)"
"$ROOT/target/release/examples/throughput_server" --bind "$HOST:$PORT" --allow "$FINGERPRINT" \
    >"$SERVER_LOG" &
SERVER_PID=$!
trap 'kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; rm -f "$SERVER_LOG"' EXIT
SERVER_FINGERPRINT=""
for _ in $(seq 1 50); do
    SERVER_FINGERPRINT="$(sed -n 's/.*fingerprint=\([0-9a-f]\{64\}\).*/\1/p' "$SERVER_LOG")"
    [ -n "$SERVER_FINGERPRINT" ] && break
    kill -0 "$SERVER_PID" 2>/dev/null || break
    sleep 0.1
done
[ -n "$SERVER_FINGERPRINT" ] || { echo "the benchmark server did not start" >&2; exit 1; }

echo "==> measuring ..."
OUTPUT="$("$ADB" shell am instrument -w -e class "$CLASS" -e swarmBench run \
    -e swarmBenchServer "$HOST:$PORT" -e swarmBenchFingerprint "$SERVER_FINGERPRINT" \
    -e swarmBenchSegments "$SEGMENTS" "$RUNNER" </dev/null)"
printf '%s\n' "$OUTPUT"
# `am instrument` exits 0 even when the test fails.
grep -q '^OK (' <<<"$OUTPUT"

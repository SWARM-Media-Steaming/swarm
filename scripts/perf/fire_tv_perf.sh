#!/usr/bin/env bash
# Fire TV performance probe: cold start, time-to-catalog and browse jank.
#
# Not a test suite (no pass/fail) — it only measures, so builds can be compared
# (e.g. debug vs uat). Usage:
#   scripts/perf/fire_tv_perf.sh [serial] [runs]
# Output: one line per run plus a summary; also appended to .run/perf/fire_tv_perf.tsv
set -euo pipefail

SERIAL="${1:-${ANDROID_SERIAL:-}}"
RUNS="${2:-3}"
PKG="app.swarm.tv"
ACT="$PKG/app.swarm.tv.app.MainActivity"
ADB=(adb)
[[ -n "$SERIAL" ]] && ADB=(adb -s "$SERIAL")

flags=$("${ADB[@]}" shell dumpsys package "$PKG" | grep -m1 "pkgFlags" | tr -d '\r' || true)
dexopt=$("${ADB[@]}" shell dumpsys package dexopt | grep -A2 "\[$PKG\]" | grep -m1 -o "status=[a-z-]*" || true)
build="release-like"; [[ "$flags" == *DEBUGGABLE* ]] && build="debuggable"
echo "build=$build dexopt=${dexopt:-unknown}"

mkdir -p .run/perf
starts=(); catalogs=(); jank=()
for i in $(seq 1 "$RUNS"); do
  "${ADB[@]}" shell am force-stop "$PKG"
  sleep 2
  "${ADB[@]}" logcat -c
  t0=$(python3 -c 'import time;print(int(time.time()*1000))')
  total=$("${ADB[@]}" shell am start -W -n "$ACT" | tr -d '\r' | awk -F': ' '/TotalTime/{print $2}')
  # Wait (max 60s) for the catalog refresh to finish.
  cat_ms=""
  for _ in $(seq 1 120); do
    if "${ADB[@]}" logcat -d -s SwarmViewModel:I '*:S' 2>/dev/null | grep -q "refresh done" \
       || "${ADB[@]}" logcat -d 2>/dev/null | grep -q "browseCatalog() refresh done"; then
      cat_ms=$(( $(python3 -c 'import time;print(int(time.time()*1000))') - t0 ))
      break
    fi
    sleep 0.5
  done
  sleep 3
  "${ADB[@]}" shell dumpsys gfxinfo "$PKG" reset >/dev/null
  for k in 22 22 22 22 22 22 22 22 20 22 22 22 22 20 21 21 21 21 19 19; do
    "${ADB[@]}" shell input keyevent "$k"
    sleep 0.35
  done
  g=$("${ADB[@]}" shell dumpsys gfxinfo "$PKG" | tr -d '\r')
  frames=$(awk -F': ' '/Total frames rendered/{print $2; exit}' <<<"$g")
  janky=$(awk -F': ' '/Janky frames/{print $2; exit}' <<<"$g")
  p90=$(awk -F': ' '/90th percentile/{print $2; exit}' <<<"$g")
  echo "run $i: start=${total}ms catalog=${cat_ms:-timeout}ms frames=$frames janky=$janky p90=$p90"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date +%FT%T)" "$build" "$i" "$total" "${cat_ms:-}" "$frames" "$janky" "$p90" >> .run/perf/fire_tv_perf.tsv
done
"${ADB[@]}" shell input keyevent 3 # HOME, leave the TV idle

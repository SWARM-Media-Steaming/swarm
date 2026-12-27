#!/usr/bin/env bash
# Refuses a phone and tablet release APK that is not the one asked for, or that
# lost something to R8. Usage: check-android-apk.sh APK VERSION_NAME VERSION_CODE [--unsigned-ok]
#
# --unsigned-ok is for CI builds of changes, which have no signing key. The
# release never passes it.
#
# Each tool's whole output is read before it is searched, as in
# check-fire-tv-apk.sh.
set -euo pipefail

apk="$1"
version="$2"
code="$3"
signing="${4:-}"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)"

refuse() {
  echo "$1" >&2
  exit 1
}

"$tools/zipalign" -c 4 "$apk"

if [[ "$signing" != --unsigned-ok ]]; then
  certs="$("$tools/apksigner" verify --print-certs "$apk")"
  echo "$certs"
  [[ "$certs" != *"CN=Android Debug"* ]] || refuse "This APK is debug-signed."
fi

badging="$("$tools/aapt" dump badging "$apk")"
grep -E "^package|native-code" <<< "$badging"
expected="package: name='app.swarm.mobile' versionCode='$code' versionName='$version' "
[[ "$badging" == *"$expected"* ]] || refuse "Wrong package name or version. Expected: $expected"
[[ "$badging" != *application-debuggable* ]] || refuse "This APK is debuggable."

# The address compiled into the app's own BuildConfig.
dex="$("$tools/dexdump" "$apk")"
address="$(LC_ALL=C awk '/Class descriptor/ { own = index($0, "Lapp/swarm/mobile/BuildConfig;") }
  own && /name +:/ { field = $3 }
  own && field == "\047SWARM_SERVICE_URL\047" && /value +:/ { print $3; field = "" }' <<< "$dex")"
[[ "$address" == '"https://stun.swarm-media.tv"' ]] || refuse "Wrong service address: ${address:-none}"

node "$(dirname "$0")/check-fire-tv-kwik.mjs" "$tools/dexdump" "$apk"

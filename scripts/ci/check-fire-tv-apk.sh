#!/usr/bin/env bash
# Refuses a Fire TV release APK that Amazon could flag, or that lost something
# to R8. Usage: check-fire-tv-apk.sh APK [--debug-signed-ok]
#
# --debug-signed-ok is for CI builds of changes, which have no signing key. The
# release never passes it.
#
# Each tool's whole output is read before it is searched. Piped into `grep -q`,
# a tool is killed when grep stops at the first match, and pipefail then turns a
# good APK into a failure and hides a permission that was found.
set -euo pipefail

apk="$1"
signing="${2:-}"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)"

refuse() {
  echo "$1" >&2
  exit 1
}

"$tools/zipalign" -c 4 "$apk"

certs="$("$tools/apksigner" verify --print-certs "$apk")"
echo "$certs"
[[ "$signing" == --debug-signed-ok || "$certs" != *"CN=Android Debug"* ]] || refuse "This APK is debug-signed. Amazon would refuse it."

badging="$("$tools/aapt" dump badging "$apk")"
grep -E "^package|native-code" <<< "$badging"
native="$(grep native-code <<< "$badging")"
[[ "$native" == *arm64-v8a* && "$native" == *armeabi-v7a* ]] || refuse "This APK does not support every Fire TV."
[[ "$badging" != *application-debuggable* ]] || refuse "This APK is debuggable."

# The app has no foreground service. A library's manifest can add the permission
# back, so this checks what actually shipped.
permissions="$("$tools/aapt" dump permissions "$apk")"
[[ "$permissions" != *android.permission.FOREGROUND_SERVICE* ]] ||
  refuse "This APK asks for FOREGROUND_SERVICE, which it does not use."

contents="$(unzip -Z1 "$apk")"
# Without it, startup and browsing run interpreted until Android compiles them.
for profile in baseline.prof baseline.profm; do
  grep -Fxq "assets/dexopt/$profile" <<< "$contents" ||
    refuse "This APK has no baseline profile at assets/dexopt/$profile."
done

for credits in open-source demo-credits; do
  grep -Fxq "assets/credits/$credits.txt" <<< "$contents" || refuse "This APK has no credits/$credits.txt."
done

node "$(dirname "$0")/check-fire-tv-kwik.mjs" "$tools/dexdump" "$apk"

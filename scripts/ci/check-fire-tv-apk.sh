#!/usr/bin/env bash
# Refuses a Fire TV release APK that Amazon could flag. Usage: check-fire-tv-apk.sh APK
#
# Each tool's whole output is read before it is searched. Piped into `grep -q`,
# a tool is killed when grep stops at the first match, and pipefail then turns a
# good APK into a failure and hides a permission that was found.
set -euo pipefail

apk="$1"
tools="$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)"

refuse() {
  echo "$1" >&2
  exit 1
}

"$tools/zipalign" -c 4 "$apk"

certs="$("$tools/apksigner" verify --print-certs "$apk")"
echo "$certs"
[[ "$certs" != *"CN=Android Debug"* ]] || refuse "This APK is debug-signed. Amazon would refuse it."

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

contents="$(unzip -l "$apk")"
for credits in open-source demo-credits; do
  [[ "$contents" == *"assets/credits/$credits.txt"* ]] || refuse "This APK has no credits/$credits.txt."
done

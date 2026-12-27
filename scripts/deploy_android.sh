#!/usr/bin/env bash
# Builds the Android phone and tablet app, installs it on a connected device and
# checks that it keeps running. For the iPhone app use deploy_ios.sh, and for
# Fire TV deploy_fire_tv.sh.
#
# Usage: scripts/deploy_android.sh [--build-only]
#
#   --build-only   builds the APK and prints where it is, with no device needed
#
# Env vars:
#   SWARM_RENDEZVOUS_URL  SWARM service built into the app. Defaults to the public
#                         one. Set it to nothing for an app that stays on your network
#   ANDROID_HOME          default ~/Library/Android/sdk
#   JAVA_HOME             default JDK 17, from macOS or Homebrew
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
fail() { echo "$1" >&2; exit 1; }

package=app.swarm.mobile
activity=$package/app.swarm.mobile.android.MainActivity
apk=clients/mobile/androidApp/build/outputs/apk/debug/androidApp-debug.apk

mode=${1:-device}
case "$mode" in
    --build-only|device) ;;
    *) fail "Run scripts/deploy_android.sh or add --build-only to build without a device." ;;
esac

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export JAVA_HOME="${JAVA_HOME:-$(/usr/libexec/java_home -v 17 2>/dev/null || echo /opt/homebrew/opt/openjdk@17)}"
export SWARM_RENDEZVOUS_URL="${SWARM_RENDEZVOUS_URL-https://stun.swarm-media.tv}"
[[ -x "$JAVA_HOME/bin/java" ]] || fail "Install JDK 17 or set JAVA_HOME to it."
[[ -d "$ANDROID_HOME" ]] || fail "Install Android SDK Platform 36 with Android Studio or set ANDROID_HOME to your SDK."
adb="$ANDROID_HOME/platform-tools/adb"

# Every adb shell call reads from /dev/null, or it would swallow the input of the
# loop it runs in.
choose_device() {
    local serial state name problem="" index=0 n
    local serials=() names=()
    while IFS=$'\t' read -r serial state; do
        case "$state" in
            device) ;;
            unauthorized) problem="Unlock the device and accept \"Allow USB debugging?\", then try again."; continue ;;
            offline) problem="Unplug the device, plug it in again and try once more."; continue ;;
            *) continue ;;
        esac
        # A Fire TV left connected by deploy_fire_tv.sh is not a phone.
        if "$adb" -s "$serial" shell pm list features </dev/null 2>/dev/null |
            grep -E 'android\.software\.leanback|amazon\.hardware\.fire_tv' >/dev/null; then
            continue
        fi
        name=$("$adb" -s "$serial" shell getprop ro.product.model </dev/null 2>/dev/null | tr -d '\r') || name=""
        serials+=("$serial")
        names+=("${name:-Android device}")
    done < <("$adb" devices)
    if (( ${#serials[@]} == 0 )); then
        fail "${problem:-Connect an Android phone or tablet with USB debugging on, or add --build-only to build without one.}"
    fi
    if (( ${#serials[@]} > 1 )); then
        for n in "${!serials[@]}"; do
            echo "$((n + 1)) ${names[$n]} (${serials[$n]})" >&2
        done
        read -rp "Choose a device number: " n || fail "No device chosen."
        [[ "$n" =~ ^[1-9][0-9]*$ ]] && (( n <= ${#serials[@]} )) || fail "There is no device with that number."
        index=$((n - 1))
    fi
    device=${serials[$index]}
    echo "Using ${names[$index]}."
}

if [[ "$mode" == device ]]; then
    [[ -x "$adb" ]] || fail "Install Android SDK Platform-Tools with Android Studio."
    choose_device
fi

clients/mobile/gradlew -p clients/mobile :androidApp:assembleDebug -PswarmIosTargets=false ||
    fail "The build failed. Check JDK 17 and Android SDK Platform 36 in docs/mobile-install/README.md, or read the error above."
if [[ "$mode" == --build-only ]]; then
    echo "Built $PWD/$apk"
    exit
fi

# Over the installed app, even a newer build, so its servers and settings are kept.
if ! installed=$("$adb" -s "$device" install -r -d "$apk" 2>&1); then
    case "$installed" in
        *INSTALL_FAILED_UPDATE_INCOMPATIBLE*)
            fail "The device has a copy of SWARM signed with another key, such as a downloaded one. Uninstall it, then try again. You will have to add your servers again." ;;
        *INSTALL_FAILED_OLDER_SDK*) fail "SWARM needs Android 8 or later." ;;
        *INSTALL_FAILED_USER_RESTRICTED*) fail "Allow the installation on the device, then try again." ;;
        *) fail "$installed" ;;
    esac
fi

"$adb" -s "$device" shell am force-stop "$package"
"$adb" -s "$device" shell am start -W -n "$activity" >/dev/null
running() { "$adb" -s "$device" shell pidof "$package" | tr -d '\r' || true; }
started=$(running)
sleep 8
# Android can restart an app that crashed, so it has to be the same process.
if [[ -z "$started" || "$(running)" != "$started" ]]; then
    "$adb" -s "$device" logcat -b crash -d -t 40 >&2 || true
    fail "SWARM closed after launch. The device's latest crash report is above."
fi
echo "SWARM is installed and running."

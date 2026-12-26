#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
fail() { echo "$1" >&2; exit 1; }
export SWARM_IOS_CONFIGURATION=Debug
bundle=app.swarm.mobile
app=clients/mobile/iosApp
products="$app/build/DerivedData/Build/Products"
mode=${1:-device}
case "$mode" in
    --simulator|device) ;;
    *) fail "Run scripts/deploy_ios.sh or add --simulator to use an iPhone simulator." ;;
esac
if ! version=$(xcodebuild -version 2>&1); then
    if [[ "$version" == *license* || "$version" == *licence* ]]; then
        fail "Open Xcode and accept its licence before trying again."
    fi
    fail "Install Xcode 26 or later and select it in Xcode Settings under Locations."
fi
[[ "$version" =~ Xcode\ ([0-9]+) ]] && (( BASH_REMATCH[1] >= 26 )) ||
    fail "Install Xcode 26 or later and select it in Xcode Settings under Locations."
if ! xcodebuild -checkFirstLaunchStatus >/dev/null 2>&1; then
    fail "Open Xcode, accept its licence and finish installing the required components."
fi
for sdk in iphoneos iphonesimulator; do
    xcrun --sdk "$sdk" --show-sdk-path >/dev/null 2>&1 ||
        fail "Install the iOS platform in Xcode Settings under Components."
done
mkdir -p "$app/build"
log="$app/build/deploy.log"
# Xcode ships the iOS SDK, so only the build notices that the platform is missing.
check_platform() {
    if grep -qE 'iOS( Simulator)?( [0-9.]+)? is not installed|install the platform' "$log"; then
        fail "Install the iOS platform in Xcode Settings under Components."
    fi
}
tools="Check JDK 17, Android SDK 36 and both Rust iOS targets in the mobile install guide, or read $log."
if [[ "$mode" == --simulator ]]; then
    devices=$(xcrun simctl list devices available --json 2>"$log") ||
        fail "Check that Xcode can reach the iOS simulator service, then try again."
    simulator=$(python3 -c '
import json, sys
phones = [d for runtime, devices in json.load(sys.stdin)["devices"].items()
          if ".iOS-" in runtime for d in devices if d["name"].startswith("iPhone")]
print(next((d["udid"] for d in phones if d["state"] == "Booted"), phones[-1]["udid"] if phones else ""))' <<<"$devices")
    [[ -n "$simulator" ]] || fail "Install an iOS simulator runtime in Xcode Settings under Components."
    # Signed with no identity. The Keychain refuses an app that isn't signed at all.
    if ! scripts/build_ios_app.sh -destination "platform=iOS Simulator,id=$simulator" \
        CODE_SIGN_IDENTITY=- build 2>&1 | tee "$log"; then
        check_platform
        fail "$tools"
    fi
    xcrun simctl bootstatus "$simulator" -b
    xcrun simctl install "$simulator" "$products/Debug-iphonesimulator/SWARM.app"
    xcrun simctl launch --terminate-running-process "$simulator" "$bundle"
    exit
fi

team=${SWARM_APPLE_TEAM_ID:-}
if [[ -z "$team" && -f "$app/team-id.local" ]]; then
    team=$(cat "$app/team-id.local")
fi
[[ "$team" =~ ^[A-Z0-9]{10}$ ]] ||
    fail "Set SWARM_APPLE_TEAM_ID to the ten characters of your team ID in Xcode."
tmp=$(mktemp -d "$app/build/deploy.XXXXXXXX")
trap 'rm -f "$tmp/devices.json" "$tmp/launch.json" "$tmp/processes.json" "$tmp/error"; rmdir "$tmp"' EXIT
device_error() {
    case "$(tr '[:upper:]' '[:lower:]' < "$tmp/error")" in
        *"developer mode"*) fail "Turn on Developer Mode in Settings under Privacy & Security, then restart your device." ;;
        *"not trusted"*|*"explicitly trusted"*|*"untrusted"*|*"trust the developer"*|*"untrusted developer"*|*"verify the developer"*)
            fail "Trust your developer profile in Settings under General → VPN & Device Management." ;;
        *"locked"*|*"passcode"*) fail "Unlock your iPhone or iPad and leave it unlocked during installation." ;;
        *"not paired"*|*"trust this computer"*) fail "Unlock your device and tap Trust This Computer." ;;
        *) fail "$1" ;;
    esac
}
run_device() {
    local hint=$1
    shift
    xcrun devicectl "$@" >/dev/null 2>"$tmp/error" || device_error "$hint"
}
no_device="Connect an unlocked iPhone or iPad by USB and tap Trust This Computer."
run_device "$no_device" list devices --json-output "$tmp/devices.json"
device=$(python3 - "$tmp/devices.json" <<'PY'
import json, sys
with open(sys.argv[1]) as file:
    devices = json.load(file)["result"]["devices"]
choices = []
for device in devices:
    hardware = device["hardwareProperties"]
    connection = device["connectionProperties"]
    if hardware.get("deviceType", "").lower() not in ("iphone", "ipad"):
        continue
    if connection.get("tunnelState") == "unavailable" or connection.get("transportType") == "unavailable":
        continue
    if connection.get("pairingState") == "unpaired":
        continue
    choices.append(device)
if not choices:
    sys.exit(1)
index = 0
if len(choices) > 1:
    for n, choice in enumerate(choices, 1):
        print(n, choice["deviceProperties"]["name"], file=sys.stderr)
    with open("/dev/tty") as tty:
        print("Choose a device number:", file=sys.stderr)
        try:
            index = int(tty.readline()) - 1
        except ValueError:
            sys.exit(1)
    if not 0 <= index < len(choices):
        sys.exit(1)
device = choices[index]
if device["deviceProperties"].get("developerModeStatus") == "disabled":
    print("Turn on Developer Mode in Settings under Privacy & Security, then restart your device.", file=sys.stderr)
    sys.exit(2)
print(device["hardwareProperties"].get("udid") or device["identifier"])
PY
) || { [[ $? == 2 ]] && exit 1; fail "$no_device"; }
if ! scripts/build_ios_app.sh -destination "platform=iOS,id=$device" \
    -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
    "DEVELOPMENT_TEAM=$team" CODE_SIGN_STYLE=Automatic build >"$log" 2>&1; then
    check_platform
    # Only what went wrong. The rest of the log names signing options and --locked.
    { grep -iE 'error:|codesign' "$log" | grep -vE -- '--locked|-allowProvisioning' || true; } >"$tmp/error"
    if grep -qiE 'signing|codesign|provisioning|profiles for|certificate|development team|account' "$tmp/error"; then
        fail "Choose your team under Signing & Capabilities in Xcode and check that your Apple account is signed in."
    fi
    if grep -q 'Unable to find a destination' "$tmp/error"; then
        device_error "$no_device"
    fi
    device_error "$tools"
fi
run_device "Check your signing team and reconnect the device." device install app --device "$device" "$products/Debug-iphoneos/SWARM.app"
run_device "Unlock the device and trust your developer profile in Settings under General → VPN & Device Management." \
    device process launch --terminate-existing --device "$device" "$bundle" --json-output "$tmp/launch.json"
sleep 5
run_device "Reconnect your device and start SWARM again." device info processes --device "$device" --json-output "$tmp/processes.json"
python3 - "$tmp/launch.json" "$tmp/processes.json" <<'PY' || fail "SWARM closed after launch, so check the device crash report in Xcode."
import json, sys
with open(sys.argv[1]) as file:
    pid = json.load(file)["result"]["process"]["processIdentifier"]
with open(sys.argv[2]) as file:
    processes = json.load(file)["result"]["runningProcesses"]
sys.exit(0 if any(p["processIdentifier"] == pid for p in processes) else 1)
PY
echo "SWARM is installed and running."

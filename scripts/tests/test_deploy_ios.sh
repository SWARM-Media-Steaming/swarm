#!/usr/bin/env bash
# What scripts/deploy_ios.sh tells the user when the build fails, with Apple's
# tools and the build replaced by ones that answer as they do on such a Mac.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
if [[ -n "${CHOMP_SCRATCH_DIR:-}" ]]; then
    temporary_dir="$(mktemp -d "$CHOMP_SCRATCH_DIR/deploy.XXXXXXXX")"
else
    temporary_dir="$(mktemp -d)"
    trap 'rm -rf "$temporary_dir"' EXIT
fi
mkdir -p "$temporary_dir/bin" "$temporary_dir/scripts" "$temporary_dir/clients/mobile/iosApp"
cp "$root/scripts/deploy_ios.sh" "$temporary_dir/scripts/"

cat > "$temporary_dir/bin/xcodebuild" <<'SCRIPT'
#!/usr/bin/env bash
[ "$1" != -version ] || echo "Xcode 26.1"
SCRIPT
cat > "$temporary_dir/bin/xcrun" <<'SCRIPT'
#!/usr/bin/env bash
if [ "$1" = simctl ]; then
    if [ "$FAKE_FAILURE" = "CoreSimulatorService connection refused" ]; then
        echo "$FAKE_FAILURE" >&2
        exit 1
    fi
    echo '{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-26-0": [{"udid": "A", "name": "iPhone 17", "state": "Shutdown"}]}}'
fi
while [ $# -gt 0 ]; do
    [ "$1" != --json-output ] || cat > "$2" <<'JSON'
{"result": {"devices": [{"identifier": "A", "deviceProperties": {"name": "Phone"},
 "hardwareProperties": {"deviceType": "iPhone"}, "connectionProperties": {"pairingState": "paired"}}]}}
JSON
    shift
done
SCRIPT
cat > "$temporary_dir/scripts/build_ios_app.sh" <<'SCRIPT'
#!/usr/bin/env bash
echo "xcodebuild $*"
echo "$FAKE_FAILURE"
exit 70
SCRIPT
chmod +x "$temporary_dir"/bin/* "$temporary_dir/scripts/build_ios_app.sh"

expect() {
    local label="$1" mode="$2" failure="$3" wanted="$4" said
    if said=$(PATH="$temporary_dir/bin:$PATH" SWARM_APPLE_TEAM_ID=ABCDE12345 FAKE_FAILURE="$failure" \
        "$temporary_dir/scripts/deploy_ios.sh" $mode 2>&1 >/dev/null); then
        echo "$label: the script reported success." >&2
        exit 1
    fi
    if [[ "$said" != *"$wanted"* || "$said" == *$'\n'* ]]; then
        echo "$label: expected one sentence with \"$wanted\" but got: $said" >&2
        exit 1
    fi
}

no_platform='xcodebuild: error: Unable to find a destination matching the provided destination specifier:
    { platform:iOS, id:A, name:Phone, error:iOS 26.1 is not installed. Please download and install the platform from Xcode > Settings > Components. }'
expect "no iOS platform" "" "$no_platform" "Install the iOS platform"
expect "no iOS platform for the simulator" --simulator "$no_platform" "Install the iOS platform"
expect "simulator service unavailable" --simulator "CoreSimulatorService connection refused" "simulator service"
expect "not signed in" "" 'error: No Account for Team "ABCDE12345".' "Apple account is signed in"
expect "no Rust target" "" 'error[E0463]: cannot find crate for `core`
error: could not run cargo rustc --locked' "both Rust iOS targets"
expect "device gone" "" 'xcodebuild: error: Unable to find a destination matching the provided destination specifier:' "Connect an unlocked iPhone"
expect "Developer Mode off" "" '{ platform:iOS, id:A, error:Developer Mode disabled }' "Turn on Developer Mode"

echo "iPhone deployment checks passed."

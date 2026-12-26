#!/usr/bin/env bash
# Builds the iOS library (crates/swarm-mobile) for iPhone and the simulator and
# packages it for an app to link. Everything goes to target/ios:
#
#   SwarmMobile.xcframework   the library, its C header and privacy manifest
#   ThirdPartyLicenses.txt    what an app has to show in its credits
#
# Usage: scripts/build_ios_framework.sh [--smoke-test]
#
#   --smoke-test   also links the framework into a small test bundle and runs
#                  that on an iPhone simulator
#
# Needs Xcode with the iOS platform, and Rust with both targets:
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

min_ios=16.0
name=SwarmMobile
templates=crates/swarm-mobile/ios
out="$PWD/target/ios"

smoke_test=no
case "${1:-}" in
    "") ;;
    --smoke-test) smoke_test=yes ;;
    *) echo "usage: $0 [--smoke-test]" >&2; exit 2 ;;
esac

if ! xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then
    echo "This needs Xcode with the iOS platform. Without it, let CI build the framework" >&2
    echo "(.github/workflows/ios-library.yml)." >&2
    exit 1
fi

# Homebrew's cargo and rustc can come first on PATH even when rustup has
# both iOS targets. Resolve the active toolchain from this checkout.
if ! command -v rustup >/dev/null && [[ -x "$HOME/.cargo/bin/rustup" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! cargo=$(rustup which cargo) || ! RUSTC=$(rustup which rustc) ||
    ! targets=$(rustup target list --installed) ||
    ! grep -qx aarch64-apple-ios <<<"$targets" ||
    ! grep -qx aarch64-apple-ios-sim <<<"$targets"; then
    echo "Install Rust with rustup and run rustup target add aarch64-apple-ios aarch64-apple-ios-sim." >&2
    exit 1
fi
export RUSTC
export PATH="$(dirname "$cargo"):$PATH"

rm -rf "$out"
mkdir -p "$out"
export CARGO_TARGET_DIR="$PWD/target"
"$cargo" run --locked -p swarm-mobile --example generate_header -- "$out/$name.h"
"$cargo" run --locked -p swarm-mobile --example third_party_licenses > "$out/ThirdPartyLicenses.txt"

# Read by both rustc and the C compiler that builds ring.
export IPHONEOS_DEPLOYMENT_TARGET="$min_ios"

slices=()
add_slice() {
    local target="$1" platform="$2" framework="$out/$1/$name.framework"
    "$cargo" rustc --locked --release -p swarm-mobile --lib --target "$target" --crate-type staticlib
    mkdir -p "$framework/Headers" "$framework/Modules"
    cp "target/$target/release/libswarm_mobile.a" "$framework/$name"
    cp "$out/$name.h" "$framework/Headers/"
    cp "$templates/module.modulemap" "$framework/Modules/"
    cp "$templates/PrivacyInfo.xcprivacy" "$templates/Info.plist" "$framework/"
    plutil -insert MinimumOSVersion -string "$min_ios" "$framework/Info.plist"
    plutil -insert CFBundleSupportedPlatforms -json "[\"$platform\"]" "$framework/Info.plist"
    slices+=(-framework "$framework")
}
add_slice aarch64-apple-ios iPhoneOS
add_slice aarch64-apple-ios-sim iPhoneSimulator
xcodebuild -create-xcframework "${slices[@]}" -output "$out/$name.xcframework"

if [ "$smoke_test" = yes ]; then
    # Any iPhone will do. Which ones exist depends on the Xcode version.
    simulator="$(xcrun simctl list devices available --json | python3 -c '
import json, re, sys
print(max(
    ([int(part) for part in re.findall(r"\d+", runtime.split("iOS-")[1])], device["udid"])
    for runtime, devices in json.load(sys.stdin)["devices"].items() if "iOS-" in runtime
    for device in devices if device["name"].startswith("iPhone")
)[1])')"
    cp -R "$templates/smoke-test" "$out/smoke-test"
    cp -R "$out/$name.xcframework" "$out/smoke-test/"
    cd "$out/smoke-test"
    xcodebuild test -scheme SwarmMobileSmoke \
        -destination "platform=iOS Simulator,id=$simulator" \
        -derivedDataPath "$out/derived-data"
fi

echo "Built $out/$name.xcframework"

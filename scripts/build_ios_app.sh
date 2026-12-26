#!/usr/bin/env bash
# Build from a checkout, without provisioning unless the caller asks for it.
set -euo pipefail
cd "$(dirname "$0")/.."
app=clients/mobile/iosApp
assets="$app/build/Assets.xcassets"
art=clients/tv-android/app/src/main/res/drawable/mascot.png
mkdir -p "$assets/AppIcon.appiconset" "$assets/Mascot.imageset"
printf '%s\n' '{"info":{"author":"xcode","version":1}}' > "$assets/Contents.json"
printf '%s\n' '{"images":[{"idiom":"universal","platform":"ios","size":"1024x1024","filename":"icon.png"}],"info":{"author":"xcode","version":1}}' > "$assets/AppIcon.appiconset/Contents.json"
printf '%s\n' '{"images":[{"idiom":"universal","scale":"3x","filename":"mascot.png"}],"info":{"author":"xcode","version":1}}' > "$assets/Mascot.imageset/Contents.json"
cp "$art" "$assets/Mascot.imageset/mascot.png"
swift "$app/Artwork.swift" "$art" "$assets/AppIcon.appiconset/icon.png"
scripts/build_ios_framework.sh
(
    cd clients/mobile
    ./gradlew :shared:writeIosSettings
)
xcodebuild -project "$app/SWARM.xcodeproj" -scheme SWARM -configuration "${SWARM_IOS_CONFIGURATION:-Debug}" \
    -derivedDataPath "$app/build/DerivedData" -xcconfig clients/mobile/shared/build/iosSettings.xcconfig \
    "$@"

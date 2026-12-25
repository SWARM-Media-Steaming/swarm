// swift-tools-version:5.9
// Proves that the XCFramework links into an iOS bundle and runs there.
// `scripts/build_ios_framework.sh --smoke-test` copies this next to a freshly
// built SwarmMobile.xcframework and runs it on a simulator.

import PackageDescription

let package = Package(
    name: "SwarmMobileSmoke",
    platforms: [.iOS(.v16)],
    products: [
        .library(name: "SwarmMobileSmoke", targets: ["SwarmMobileSmoke"]),
    ],
    targets: [
        .binaryTarget(name: "SwarmMobile", path: "SwarmMobile.xcframework"),
        .target(name: "SwarmMobileSmoke", dependencies: ["SwarmMobile"]),
        .testTarget(name: "SwarmMobileSmokeTests", dependencies: ["SwarmMobileSmoke"]),
    ]
)

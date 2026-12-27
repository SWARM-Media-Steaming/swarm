# SWARM for phones and tablets

The Android, iPhone and iPad apps share screens and rules. Each app
plays media from your own SWARM Server, and connects the way the Fire TV app does: the app
shows a code, and you enter it in SWARM Server.

What it does and how it differs from the TV apps is in the
[feature list](../../.claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md).
Design notes and lessons are in the
[Android platform notes](../../.claude/skills/swarm-client-platform-knowledge/references/platform-notes/android-mobile.md).

To put the app on your own phone, see [Install SWARM on a phone](../../docs/mobile-install/README.md).
Every stable [release](../../docs/releasing/README.md) has a signed `SWARM_<version>_android.apk`.
The iPhone and Android apps must stay as close as possible, as the
[mobile parity rule](../../.claude/rules/mobile-parity.md) explains.

## Layout

| Folder | What it is |
| --- | --- |
| `shared/src/commonMain` | Screens, state and rules. No `java.*` or `android.*` |
| `shared/src/androidMain` | Android's side of `platform/Platform.kt`: connections, storage, players |
| `androidApp` | The activity, manifest and packaging |
| `store/google-play` | Draft texts for Google Play |
| [`../tv-android/core`](../tv-android/core) | Protocol and catalog code shared with Fire TV |
| [`../tv-android/android-shared`](../tv-android/android-shared) | Android code shared with Fire TV |
| `shared/src/iosMain` | iOS transport, discovery, session and player adapters |
| `iosApp` | Xcode project, Swift shell, Keychain, Bonjour and AVPlayer |
| `store/app-store` | Draft iOS listing and review notes |

## Build and test

You need JDK 17 and an Android SDK with platform 36. Set `ANDROID_HOME`, or put `sdk.dir` in
`local.properties`.

```bash
./gradlew :shared:testDebugUnitTest :androidApp:testDebugUnitTest   # rules, and screens on fakes
./gradlew :androidApp:assembleDebug                                 # an app to install
./gradlew :shared:compileKotlinIosArm64                             # shared code still fits iOS
./gradlew :androidApp:checkPageSize                                 # release App Bundle and its checks
```

To build the app and put it on a connected phone, run `scripts/deploy_android.sh` from the
repository root.

To test the real connection against a small Rust server:

```bash
(cd ../.. && cargo build -p swarm-p2p --example test_peer)
./gradlew :core:interopTest --tests '*TestPeerInteropTest'
```

`release` is optimized by R8. The rules shared with Fire TV are in
`../tv-android/proguard-shared.pro`; this app's own are in `androidApp/proguard-rules.pro`.
CI also builds the release APK for every change and checks it with
`scripts/ci/check-android-apk.sh`, including the kwik members SWARM reaches by reflection.

CI runs all of these for every change (`test-mobile` in
[release.yml](../../.github/workflows/release.yml)), and releases wait for these Android checks. No test needs a phone. Changes to `:core` affect both mobile apps and Fire TV.

## Settings for a build

| Gradle property | Environment variable | What it sets |
| --- | --- | --- |
| `swarmRendezvousUrl` | `SWARM_RENDEZVOUS_URL` | Address of the SWARM service. Must start with `https://`. Without it, codes from the service, the demo and connections away from home are off |
| `swarmVersionCode` | `SWARM_VERSION_CODE` | Version code. Defaults to the number of commits |
| `swarmVersionName` | `SWARM_VERSION_NAME` | Version shown in Settings |
| `swarmIosTargets` | | `false` leaves out the iOS targets, which saves a large download |

## Publish on Google Play

Publishing to Google Play is done by hand. CI builds the App Bundle only to check it.

1. Put the upload key at `androidApp/upload.keystore`, which git ignores, and set
   `SWARM_MOBILE_KEYSTORE_PASSWORD` and `SWARM_MOBILE_KEY_ALIAS`. Without the file, the
   bundle is built unsigned and Google Play will not take it.
2. Run `./gradlew :androidApp:checkPageSize` with the service address, version code and
   version name set. The bundle is in `androidApp/build/outputs/bundle/release`.
3. Try it on a real phone and a tablet: add a server, play a movie and a song, and connect
   over mobile data.
4. Upload it to an internal test track, and fill in the listing from
   [`store/google-play`](store/google-play).

## Build and test iOS

Follow the [install guide](../../docs/mobile-install/README.md) for Xcode 26 or
later, Apple silicon and Rust targets. The app supports iOS and iPadOS 16 and
later. Run `scripts/deploy_ios.sh` from the repository root, or add
`--simulator` for a build that needs no Apple account. The script generates the icon and launch
image from the Fire TV mascot and builds [SwarmMobile](../../crates/swarm-mobile/README.md)
and the shared Kotlin framework. The same Gradle properties and environment
variables above set the service, build number and version. Use a numeric
version for a store build. With no service, use LAN discovery or enter an IP.

From this folder, `./gradlew :shared:iosSimulatorArm64Test` runs the shared
rules and iOS tests. From the repository root the
[iOS workflow](../../.github/workflows/ios-library.yml) also builds the
test peer, installs `imageio-ffmpeg` for the audio and video fixtures and runs
`python3 scripts/ci/ios_simulator.py`. It waits for any other checkout's run on the
same computer, because they share the simulators and the test server's port.
`python3 -B clients/mobile/iosApp/Tests/Player/player_test.py` tests the real
player code with the Command Line Tools and `imageio-ffmpeg`.
The simulator run tests the Keychain, the real Compose onboarding, a pinned connection,
catalog loading and playback through AVPlayer. It runs independently of releases.

See the [iOS platform notes](../../.claude/skills/swarm-client-platform-knowledge/references/platform-notes/ios.md)
for limitations and [store drafts](store/app-store) for review preparation.

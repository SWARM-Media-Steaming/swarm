# SWARM for phones and tablets

The Android app, written so an iPhone and iPad app can share its screens and rules. It
plays media from your own SWARM Server, and connects the way the Fire TV app does: the app
shows a code, and you enter it in SWARM Server.

What it does and how it differs from the TV apps is in the
[feature list](../../.claude/skills/swarm-client-platform-knowledge/references/feature-inventory.md).
Design notes and lessons are in the
[platform notes](../../.claude/skills/swarm-client-platform-knowledge/references/platform-notes/android-mobile.md).

To put the app on your own phone, see [Install SWARM on a phone](../../docs/mobile-install/README.md).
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

Changing one of the last two changes the Fire TV app as well.

## Build and test

You need JDK 17 and an Android SDK with platform 36. Set `ANDROID_HOME`, or put `sdk.dir` in
`local.properties`.

```bash
./gradlew :shared:testDebugUnitTest :androidApp:testDebugUnitTest   # rules, and screens on fakes
./gradlew :androidApp:assembleDebug                                 # an app to install
./gradlew :shared:compileKotlinIosArm64                             # shared code still fits iOS
./gradlew :androidApp:checkPageSize                                 # release App Bundle and its checks
```

To test the real connection against a small Rust server:

```bash
(cd ../.. && cargo build -p swarm-p2p --example test_peer)
./gradlew :core:interopTest --tests '*TestPeerInteropTest'
```

CI runs all of these for every change (`test-mobile` in
[release.yml](../../.github/workflows/release.yml)), and nothing is released unless they
pass. No test needs a phone, and the app has not yet been tried on a real one.

## Settings for a build

| Gradle property | Environment variable | What it sets |
| --- | --- | --- |
| `swarmRendezvousUrl` | `SWARM_RENDEZVOUS_URL` | Address of the SWARM service. Must start with `https://`. Without it, codes from the service, the demo and connections away from home are off |
| `swarmVersionCode` | `SWARM_VERSION_CODE` | Version code. Defaults to the number of commits |
| `swarmVersionName` | `SWARM_VERSION_NAME` | Version shown in Settings |
| `swarmIosTargets` | | `false` leaves out the iOS targets, which saves a large download |

## Publish on Google Play

Publishing is done by hand. CI builds the App Bundle only to check it.

1. Put the upload key at `androidApp/upload.keystore`, which git ignores, and set
   `SWARM_MOBILE_KEYSTORE_PASSWORD` and `SWARM_MOBILE_KEY_ALIAS`. Without the file, the
   bundle is built unsigned and Google Play will not take it.
2. Run `./gradlew :androidApp:checkPageSize` with the service address, version code and
   version name set. The bundle is in `androidApp/build/outputs/bundle/release`.
3. Try it on a real phone and a tablet: add a server, play a movie and a song, and connect
   over mobile data.
4. Upload it to an internal test track, and fill in the listing from
   [`store/google-play`](store/google-play).

## Adding iOS

Everything in `shared/src/commonMain` already compiles for iPhone and iPad. An iOS app
needs an `iosMain` that implements `Platform` (connections over QUIC, discovery, Keychain,
players), an app project, and CI on a Mac. The connections are ready as a library:
[`crates/swarm-mobile`](../../crates/swarm-mobile/README.md).

# Platform notes — Android phones and tablets

`clients/mobile` (#709). Kotlin Multiplatform with Compose Multiplatform, Media3, Coil 3,
kwik. `minSdk 26`, `targetSdk 36`, app ID `app.swarm.mobile`. Building, testing and
signing are in [its README](../../../../../clients/mobile/README.md). This file is the delta
from [Fire TV](fire-tv.md), whose connection and catalog code it shares.

**Never run on real hardware so far.** Tests cover the rules, the real screens on fakes
(Robolectric) and the real transport against a Rust test server. Still unproven: decoders,
hole punching from a mobile network, discovery on real Wi-Fi, lock screen controls, and
battery use.

## Where the code lives

| Module | Holds | Built by |
|---|---|---|
| `clients/tv-android/core` | Protocol, transport, catalog, and platform-free rules (Kid Mode, grouping, connection failures) | Fire TV and mobile |
| `clients/tv-android/android-shared` | Android code both apps need: keys, tokens, discovery, capabilities, diagnostics. A source folder, not a module | Fire TV and mobile |
| `clients/mobile/shared` | The app: screens and state in `commonMain`, Android's side of `Platform` in `androidMain` | mobile |
| `clients/mobile/androidApp` | Activity, manifest, packaging | mobile |

The [iOS app](ios.md) implements the same platform interfaces using
`crates/swarm-mobile` for QUIC and AVPlayer for playback. Changes to common
screens and rules affect both apps.

## Portable-concept ↔ platform-primitive map

| Portable concept | Primitive |
|---|---|
| Observable app state | `StateFlow`s on `AppModel`, held by the `Application`, not by an activity |
| Navigation | `Navigator`, a plain list of pages |
| Durable state | One `SharedPreferences` file of JSON values (`SavedState`). No Room: nothing here is queried |
| Secrets, device identity | Same classes as Fire TV (Keystore key, encrypted token) |
| Media→player bridge | `PeerLoopbackProxy` with a random secret per launch as the first part of every path |
| Video | `ExoEngine` + a bare `SurfaceView`-backed `PlayerView`, own touch controls |
| Music in the background | `MediaSessionService` of type `mediaPlayback` |
| Network changes | `registerDefaultNetworkCallback` |

## Lessons learned

- **`release` is optimized by R8 (#787), Android only; iPhone needs no change.** Rules for
  shared code live once, in `clients/tv-android/proguard-shared.pro`; never copy them here.
  R8 breaks reflection without an error, so `scripts/ci/check-android-apk.sh` checks the
  APK in CI and in the release. The optimized build has not been run on a phone.
- **The link to the SWARM service dies silently with its network.** A WebSocket left on the
  old network can look open for a long time, and `close()` waits for an answer that never
  comes. `AndroidServerTransport.dropConnections` therefore uses `SignalingClient.abort()`,
  and `CatalogSession.beforePunch` opens a new link with the same token and device before the
  next hole punch, whoever asks for it (the app or a player's reconnect). An attempt that
  was waiting on the old link is made once more on the new one. iOS does the same inside
  `swarm-mobile` (`network_changed`).
- **The proxy secret must stay out of anything saved.** URLs change on every launch, so
  artwork is cached under its server and path instead, and reports are passed through
  `redactForReport`. Any app on the phone can call `127.0.0.1`, which is why the secret
  exists. Fire TV starts its proxy without one.
- **Never give a `MediaSession` a media item that has an address.** Media3 publishes the
  playing item's URI in the system's metadata, which any app with notification access can
  read. `MusicEngine` shows the session a copy of the playlist without addresses.
- **Never put a JSON library's error message in an error of ours.** It quotes the input,
  which can hold tokens, and errors are logged and shown.
- **A `SimpleBasePlayer` wrapper may crash while loading.** ExoPlayer can still report
  `isLoading` after it was stopped, and `ForwardingSimpleBasePlayer` throws on that
  combination. `MusicEngine`'s `Settled` hides it. Stopping or skipping a song that was
  still loading crashed the app without it.
- **The music service can end while music is paused** (the app swiped away, or Android
  reclaiming it). Playing again has to start it again.
- **Do not advertise AC-3 by default.** Fire TV's baseline includes it, but many phones
  cannot decode it. Mobile starts from `CapabilityProfile.phoneBaseline()` and
  adds what the device's decoders report, then applies the mobile data limit.
- **Home network access needs no permission while the app targets API 36.** From API 37,
  `ACCESS_LOCAL_NETWORK` must be asked for, with a reason, when someone looks for a server,
  and refusing it must leave the app usable through SWARM.
- **Media notifications need no notification permission.** Do not add
  `POST_NOTIFICATIONS` for them.
- **16 KB pages:** native libraries come with dependencies, so any update can bring in one
  Google Play refuses. `:androidApp:checkPageSize` reads the finished bundle, in CI too.
- **Releases carry the APK.** `release-media-server.yml` signs it with the Fire TV app's
  key (never change that key: installed copies could not update) and checks it. A
  self-built copy has another signature and must be uninstalled first.
- **Release lint only runs on a release build.** A debug build and all tests passed while
  the bundle could not be built. Run `checkPageSize` after manifest or resource changes.
- **`:core` is compiled by two Kotlin versions.** The language features you use must work
  in the older one (Fire TV's). Each build has its own output folder for it.
- **Robolectric:** 4.14 goes up to SDK 35, set in `robolectric.properties`. It does not
  create content providers at startup, so the tests' `TestApplication` creates the one
  Compose resources need. `captureToImage()` hangs. Drawing the window's `decorView` onto a
  bitmap works for a quick look at a screen.

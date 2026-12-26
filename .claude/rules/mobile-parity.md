---
paths:
  - "clients/mobile/**"
  - "clients/tv-android/core/**"
  - "clients/tv-android/android-shared/**"
  - "crates/swarm-mobile/**"
---

# The iPhone and Android apps are one app

SWARM for iPhone and iPad must be as close as possible to SWARM for Android
phones and tablets: the same screens, layout, wording, settings, defaults and
behavior. Someone who switches phones should notice nothing but the phone. The
Android app is the reference.

- **Write it once.** Screens, state, rules, wording and colors belong in
  `clients/mobile/shared/src/commonMain`. Never write a second version of a
  screen or a rule for one platform, in SwiftUI or in Kotlin.
- **Platform code only does what the platform must do**: connections, secure
  storage, discovery, players, lock screen controls and packaging. It sits behind
  `platform/Platform.kt`. Shared code does not ask which phone it runs on. If the
  two have to differ, give `Platform` a capability that says how.
- **Ship to both in the same change.** A feature, fix or changed default is not
  done until both apps have it and both apps' tests pass. When `Platform` gains
  something, supply it on both sides. If one side truly cannot follow yet, record
  it as a gap in the feature inventory and open an issue.
- **A difference needs a reason the platform forces**: an Apple or Google rule, a
  missing system feature, or a system gesture people rely on. "iOS apps usually
  look like this", "it was easier" and "no time" are not reasons. Record each
  difference with its reason in the deviation table of the
  [feature inventory](../skills/swarm-client-platform-knowledge/references/feature-inventory.md).
  One allowed difference in publishing: every release carries an Android APK,
  but no iPhone file, because Apple does not let people install a downloaded one.
- **Test shared behavior in `commonTest`**, so one test covers both apps. Platform
  tests cover only platform code.

Until the iPhone app exists, keep `commonMain` compiling for iOS, and do not add
anything to it that an iPhone could not do.

For the Fire TV and Roku apps, follow the
[cross-client parity skill](../skills/swarm-cross-client-parity/SKILL.md).

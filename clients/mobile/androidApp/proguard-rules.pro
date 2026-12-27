# The phone and tablet app's own R8 rules for `release` (see build.gradle.kts).
# What it shares with Fire TV is in ../../tv-android/proguard-shared.pro.

# Compose Multiplatform resources need no rule: they are assets read by path,
# and resource shrinking is off. The libraries bring their own rules.

# The release check reads the service address out of the built APK. Its value
# is inlined where it is used, so R8 would otherwise drop the class.
-keep class app.swarm.mobile.BuildConfig { *; }

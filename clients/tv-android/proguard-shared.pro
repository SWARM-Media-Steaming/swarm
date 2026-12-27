# R8 rules for the code both Android apps ship (core, android-shared and their
# libraries). Fire TV (app/build.gradle.kts) and the phone and tablet app
# (../mobile/androidApp/build.gradle.kts) both read this file: change rules
# here, never copy them.

# Readable stack traces in logcat and problem reports.
-dontobfuscate

# SWARM's transport code makes the reflection lookups below. Keeping its
# members stops R8 folding the lookup helpers away, so check-fire-tv-kwik.mjs can
# still tell which members the shipped code asks for.
-keep,allowoptimization class app.swarm.tv.core.transport.** { *; }

# kwik (QUIC) — KwikFlowControl reaches into kwik internals by reflection,
# so field/method names and members must survive untouched. The reflection fails
# silently, so scripts/ci/check-fire-tv-kwik.mjs checks both built APKs. Its TLS stack
# (agent15), HKDF and siphash are small; keep them whole too.
-keep class tech.kwik.** { *; }
-keep class at.favre.lib.** { *; }
-keep class io.whitfin.** { *; }
-keep class com.io7m.** { *; }
-dontwarn tech.kwik.**
-dontwarn at.favre.lib.**

# Optional/compile-only references pulled in by libraries.
-dontwarn org.bouncycastle.**
-dontwarn org.conscrypt.**
-dontwarn org.openjsse.**
-dontwarn javax.annotation.**
-dontwarn com.google.errorprone.annotations.**
-dontwarn org.slf4j.**
-dontwarn org.osgi.annotation.**

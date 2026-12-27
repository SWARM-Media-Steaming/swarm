# R8 rules for the optimized `release` and `uat` builds (see app/build.gradle.kts).
#
# Goal: get R8's optimization of the large library surface (Compose, Kotlin,
# coroutines, Media3, OkHttp) without risking behavior changes in SWARM's
# own code, which the instrumented UAT suite reaches into directly
# (MainActivity's *ForUat hooks, UatTestTags, the Android*Store classes,
# AppDatabase, core catalog/peer/watch models).

# Readable stack traces in logcat and the UAT failure-evidence bundle.
-dontobfuscate

# SWARM's own code: keep every class/member (tests and reflection reach in),
# but still let R8 optimize method bodies.
-keep,allowoptimization class app.swarm.tv.** { *; }

# kwik (QUIC) — KwikFlowControl reaches into kwik internals by reflection,
# so field/method names and members must survive untouched. The reflection fails
# silently, so scripts/ci/check-fire-tv-apk.sh checks these in the built APK. Its TLS stack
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

# Fire TV's own R8 rules for the optimized `release` and `uat` builds (see
# app/build.gradle.kts). What the shared networking code needs is in
# ../proguard-shared.pro, which the phone and tablet app uses too.
#
# Goal: get R8's optimization of the large library surface (Compose, Kotlin,
# coroutines, Media3, OkHttp) without risking behavior changes in SWARM's
# own code, which the instrumented UAT suite reaches into directly
# (MainActivity's *ForUat hooks, UatTestTags, the Android*Store classes,
# AppDatabase, core catalog/peer/watch models).

# SWARM's own code: keep every class/member (tests and reflection reach in),
# but still let R8 optimize method bodies.
-keep,allowoptimization class app.swarm.tv.** { *; }

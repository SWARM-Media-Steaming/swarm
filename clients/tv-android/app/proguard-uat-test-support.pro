# Extra R8 rules for the `uat` build only: keep the library surface the
# instrumented UAT APK links against.
#
# AGP strips every class the app already ships out of the androidTest APK
# and loads the test against the app's dex at runtime. With R8 shrinking the
# app, anything the tests use but the app doesn't (androidx.tracing,
# androidx.test, Compose semantics/test APIs, Kotlin stdlib helpers) would
# be missing — the first attempt failed with
#   ClassNotFoundException: androidx.tracing.Trace
# in AndroidJUnitRunner.onCreate. The separately compiled test APK also
# subclasses shared library classes. For example, TestScopeImpl overrides
# JobSupport.toString(), which R8 made final when optimizing the app alone.
# Keep the shared libraries' classes, members, and modifiers as compiled.
# ART can still compile these classes from the bundled baseline profile.
-keep class androidx.** { *; }
-keep class kotlin.** { *; }
-keep class kotlinx.** { *; }
-keep class org.junit.** { *; }
-keep class junit.** { *; }
-keep class org.hamcrest.** { *; }
-dontwarn org.junit.**
-dontwarn junit.**
-keep class com.google.common.** { *; }
-dontwarn com.google.common.**

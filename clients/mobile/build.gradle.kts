// Root project. See :shared (the app), :androidApp (its Android shell) and
// :core (../tv-android/core, shared with Fire TV).
plugins {
    alias(libs.plugins.kotlin.multiplatform) apply false
    alias(libs.plugins.kotlin.android) apply false
    alias(libs.plugins.kotlin.serialization) apply false
    alias(libs.plugins.kotlin.compose) apply false
    alias(libs.plugins.android.application) apply false
    alias(mobile.plugins.android.library) apply false
    alias(mobile.plugins.compose.multiplatform) apply false
}

// The Fire TV build compiles :core with another Kotlin version, so the two
// must not share an output folder.
project(":core") {
    layout.buildDirectory.set(rootProject.layout.buildDirectory.dir("core"))
}

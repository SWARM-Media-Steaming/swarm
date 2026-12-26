pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
    versionCatalogs {
        // One list of libraries for both Android clients, so the QUIC, player
        // and HTTP code Fire TV proves is the same version here. Only the
        // toolchain differs: Compose Multiplatform and API 36 need newer
        // Kotlin and Android plugins than Fire TV is pinned to.
        create("libs") {
            from(files("../tv-android/gradle/libs.versions.toml"))
            version("kotlin", "2.2.21")
            version("agp", "8.13.2")
        }
        create("mobile") { from(files("gradle/mobile.versions.toml")) }
    }
}

apply(from = "../tv-android/gradle/one-build-at-a-time.settings.gradle.kts")

rootProject.name = "swarm-mobile"
// Shared with the Fire TV app, which owns it.
include(":core")
project(":core").projectDir = file("../tv-android/core")
include(":shared")
include(":androidApp")

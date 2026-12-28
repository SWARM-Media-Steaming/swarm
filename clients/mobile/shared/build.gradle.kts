// The SWARM app itself: screens, state and rules, written once in Kotlin and
// Compose Multiplatform.
//
//   src/commonMain   everything that isn't tied to a platform. No java.* or
//                    android.* here; what a platform must supply is an
//                    interface in platform/Platform.kt.
//   src/androidMain  Android's side of those interfaces (QUIC, discovery,
//                    Keystore, Media3).
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.kotlin.multiplatform)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.kotlin.compose)
    alias(mobile.plugins.android.library)
    alias(mobile.plugins.compose.multiplatform)
}

kotlin {
    jvmToolchain(17)
    androidTarget {
        compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
    }
    if (providers.gradleProperty("swarmIosTargets").orNull.toBoolean()) {
        listOf(iosArm64(), iosSimulatorArm64()).forEach { target ->
            target.binaries.framework {
                baseName = "SwarmKit"
                isStatic = true
                binaryOption("bundleId", "app.swarm.mobile.shared")
            }
        }
    }

    sourceSets {
        commonMain.dependencies {
            api(project(":core"))
            implementation(compose.runtime)
            implementation(compose.foundation)
            implementation(compose.material3)
            implementation(compose.ui)
            implementation(compose.components.resources)
            implementation(mobile.coil.compose)
            implementation(libs.kotlinx.coroutines.core)
            implementation(libs.kotlinx.serialization.json)
        }
        commonTest.dependencies {
            implementation(kotlin("test"))
            implementation(libs.kotlinx.coroutines.test)
        }
        if (providers.gradleProperty("swarmIosTargets").orNull.toBoolean()) {
            iosMain.dependencies {
                implementation(mobile.coil.network.ktor)
                implementation(mobile.ktor.darwin)
            }
        }
        androidMain {
            // Discovery, Keystore, capability and diagnostics code that the
            // Fire TV app uses as well.
            kotlin.srcDir("../../tv-android/android-shared/src/main/kotlin")
            dependencies {
                implementation(mobile.coil.network.okhttp)
                implementation(libs.androidx.core.ktx)
                implementation(libs.kotlinx.coroutines.android)
                implementation(libs.security.crypto)
                implementation(libs.media3.exoplayer)
                implementation(libs.media3.common)
                implementation(libs.media3.hls)
                implementation(libs.media3.ui)
                implementation("androidx.media3:media3-session:${libs.versions.media3.get()}")
            }
        }
    }
}

android {
    namespace = "app.swarm.mobile.shared"
    compileSdk = 36
    defaultConfig { minSdk = 26 }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

// The mascot is the Fire TV app's own file, not a copy.
val brandArtwork by tasks.registering(Copy::class) {
    from("../../tv-android/app/src/main/res/drawable") { include("mascot.png") }
    into(layout.buildDirectory.dir("brandArtwork/drawable"))
}

compose.resources {
    packageOfResClass = "app.swarm.mobile.resources"
    customDirectory("commonMain", brandArtwork.map { layout.buildDirectory.dir("brandArtwork").get() })
}

// Xcode consumes only checked values. Keep URL slashes out of xcconfig
// comments and keep the human-readable version separate from the numeric one.
tasks.register("writeIosSettings") {
    val output = layout.buildDirectory.file("iosSettings.xcconfig")
    val service = providers.gradleProperty("swarmRendezvousUrl").orElse(providers.environmentVariable("SWARM_RENDEZVOUS_URL"))
        .orElse("https://stun.swarm-media.tv")
    val name = providers.gradleProperty("swarmVersionName").orElse(providers.environmentVariable("SWARM_VERSION_NAME"))
    val number = providers.gradleProperty("swarmVersionCode").orElse(providers.environmentVariable("SWARM_VERSION_CODE"))
    val height = providers.exec {
        commandLine("git", "rev-list", "--count", "HEAD")
        isIgnoreExitValue = true
    }.standardOutput.asText
    doLast {
        val url = service.get().trim().trimEnd('/')
        require(url.isEmpty() || url.matches(Regex("https://[a-zA-Z0-9.-]+(:[0-9]+)?(/[a-zA-Z0-9._~/-]+)*"))) {
            "Set swarmRendezvousUrl to an HTTPS service address."
        }
        val version = name.orNull ?: "0.1.0-dev"
        require(version.matches(Regex("[A-Za-z0-9._-]+"))) { "Use a simple version name." }
        val code = number.orNull?.toIntOrNull() ?: height.get().trim().toIntOrNull() ?: 1
        require(code > 0) { "Use a positive version code." }
        val file = output.get().asFile
        file.parentFile.mkdirs()
        file.writeText(
            """
            SLASH = /
            SWARM_SERVICE_URL = ${url.replace("/", "$(SLASH)")}
            SWARM_VERSION_NAME = $version
            MARKETING_VERSION = ${version.substringBefore('-')}
            CURRENT_PROJECT_VERSION = $code
            """.trimIndent() + "\n",
        )
    }
}

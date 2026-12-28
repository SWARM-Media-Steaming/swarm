// The Android shell around :shared: an activity, the manifest, and packaging
// for releases and Google Play. Everything the viewer sees comes from :shared.
import com.android.build.api.artifact.SingleArtifact
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.zip.ZipFile
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

fun setting(property: String, variable: String): String? =
    providers.gradleProperty(property).orElse(providers.environmentVariable(variable)).orNull

android {
    namespace = "app.swarm.mobile"
    compileSdk = 36

    defaultConfig {
        applicationId = "app.swarm.mobile"
        minSdk = 26
        targetSdk = 36
        // The same number the server and Fire TV releases use. Locally, the
        // height of the git history, so a newer build always installs over
        // an older one.
        val gitHeight = runCatching {
            providers.exec {
                commandLine("git", "rev-list", "--count", "HEAD")
                isIgnoreExitValue = true
            }.standardOutput.asText.get().trim().toIntOrNull()
        }.getOrNull()
        versionCode = setting("swarmVersionCode", "SWARM_VERSION_CODE")?.toIntOrNull() ?: gitHeight ?: 1
        versionName = setting("swarmVersionName", "SWARM_VERSION_NAME") ?: "0.1.0-dev"
        val serviceUrl = (setting("swarmRendezvousUrl", "SWARM_RENDEZVOUS_URL") ?: "https://stun.swarm-media.tv")
            .replace("\\", "\\\\").replace("\"", "\\\"")
        buildConfigField("String", "SWARM_SERVICE_URL", "\"$serviceUrl\"")
    }

    buildFeatures { buildConfig = true }

    // The release workflow (with the Fire TV app's key) and whoever publishes to
    // Google Play put the store file here. It is never committed; without it
    // release builds are left unsigned.
    val uploadKey = file("upload.keystore")
    signingConfigs {
        if (uploadKey.exists()) {
            create("release") {
                storeFile = uploadKey
                storePassword = providers.environmentVariable("SWARM_MOBILE_KEYSTORE_PASSWORD").orNull.orEmpty()
                keyAlias = providers.environmentVariable("SWARM_MOBILE_KEY_ALIAS").orNull.orEmpty()
                // keytool makes PKCS12 stores, whose keys share the store's password.
                keyPassword = storePassword
            }
        }
    }
    buildTypes {
        release {
            // Optimized like the Fire TV release. R8 can break reflection
            // without any error, so CI checks the built APK
            // (scripts/ci/check-android-apk.sh).
            isMinifyEnabled = true
            isShrinkResources = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "../../tv-android/proguard-shared.pro",
                "proguard-rules.pro",
            )
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging {
        resources.excludes.add("META-INF/*.version")
    }
    // Robolectric runs the real activity in JVM tests, on :shared's fakes.
    testOptions { unitTests.isIncludeAndroidResources = true }
    sourceSets["test"].kotlin.srcDir("../shared/src/commonTest/kotlin/app/swarm/mobile/fakes")
}

kotlin {
    jvmToolchain(17)
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
}

// The launcher icon is the Fire TV app's mascot, not a copy of it.
abstract class CopyArtwork : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val mascot: RegularFileProperty

    @get:OutputDirectory
    abstract val resources: DirectoryProperty

    @TaskAction
    fun copy() {
        mascot.get().asFile.copyTo(resources.file("drawable-nodpi/mascot.png").get().asFile, overwrite = true)
    }
}
val iconArtwork = tasks.register<CopyArtwork>("iconArtwork") {
    mascot.set(file("../../tv-android/app/src/main/res/drawable/mascot.png"))
}

/**
 * Google Play refuses an app with a native library that can't be loaded on a
 * device with 16 KB memory pages. They come with other people's packages, so
 * any update can bring one in.
 */
abstract class CheckPageSize : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val bundle: RegularFileProperty

    @TaskAction
    fun check() = ZipFile(bundle.get().asFile).use { zip ->
        val libraries = zip.entries().asSequence()
            .filter { it.name.endsWith(".so") && ("/arm64-v8a/" in it.name || "/x86_64/" in it.name) }.toList()
        val tooSmall = libraries.filterNot { library -> loadsOn16KbPages(zip.getInputStream(library).use { it.readBytes() }) }
        if (tooSmall.isNotEmpty()) {
            throw GradleException("Not built for 16 KB memory pages:\n" + tooSmall.joinToString("\n") { it.name })
        }
        logger.lifecycle("All ${libraries.size} 64-bit native libraries support 16 KB memory pages.")
    }

    /** Every part of a 64-bit ELF file that is loaded (PT_LOAD) has to be aligned to at least 16 KB. */
    private fun loadsOn16KbPages(library: ByteArray): Boolean {
        val elf = ByteBuffer.wrap(library).order(ByteOrder.LITTLE_ENDIAN)
        val headers = elf.getLong(0x20).toInt()
        val size = elf.getShort(0x36).toInt()
        val count = elf.getShort(0x38).toInt()
        return (0 until count).map { headers + it * size }
            .filter { elf.getInt(it) == 1 }
            .all { elf.getLong(it + 0x30) >= 16 * 1024 }
    }
}

androidComponents.onVariants { variant ->
    variant.sources.res?.addGeneratedSourceDirectory(iconArtwork, CopyArtwork::resources)
    if (variant.buildType == "release") {
        tasks.register<CheckPageSize>("checkPageSize") {
            description = "Builds the release App Bundle and checks its native libraries for 16 KB page support."
            group = "verification"
            bundle.set(variant.artifacts.get(SingleArtifact.BUNDLE))
        }
    }
}

dependencies {
    implementation(project(":shared"))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.kotlinx.coroutines.android)
    implementation(mobile.coil.compose)

    testImplementation(kotlin("test"))
    testImplementation(libs.robolectric)
    testImplementation(libs.kotlinx.coroutines.test)
    testImplementation(mobile.compose.ui.test.junit4)
    testImplementation("androidx.media3:media3-session:${libs.versions.media3.get()}")
    // A stand-in SWARM service and a throwaway identity for the connection code.
    testImplementation(libs.okhttp.mockwebserver)
    testImplementation(libs.kotlinx.serialization.json)
    testImplementation(libs.bouncycastle.pkix)
    testImplementation(libs.bouncycastle.prov)
    debugImplementation(mobile.compose.ui.test.manifest)
}
